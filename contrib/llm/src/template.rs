//! Prompt templates: YAML files in `templates/`, in llm's format.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bashkit::CommandContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{Result, fail};
use crate::files;

/// `deny_unknown_fields`: llm templates can also name tools and Python
/// functions, and leaving those out silently would change what a template does.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct Template {
    #[serde(skip_serializing)]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_object: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fragments: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub system_fragments: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extract: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extract_last: bool,
}

pub(crate) fn dir(ctx: &CommandContext<'_>) -> PathBuf {
    files::user_dir(ctx).join("templates")
}

fn path(ctx: &CommandContext<'_>, name: &str) -> Result<PathBuf> {
    if name.is_empty() || name.contains('/') || name.starts_with('.') {
        return Err(fail(format!("Invalid template name: {name}")));
    }
    Ok(dir(ctx).join(format!("{name}.yaml")))
}

pub(crate) async fn text(ctx: &CommandContext<'_>, name: &str) -> Result<String> {
    files::read_own(ctx, &path(ctx, name)?)
        .await?
        .ok_or_else(|| fail(format!("Invalid template: {name}")))
}

pub(crate) fn parse(name: &str, text: &str) -> Result<Template> {
    // As in llm, a file that is only a string is the prompt.
    let value: serde_norway::Value = serde_norway::from_str(text)
        .map_err(|error| fail(format!("Invalid YAML in template {name}: {error}")))?;
    if let serde_norway::Value::String(prompt) = value {
        return Ok(Template {
            prompt: Some(prompt),
            ..Default::default()
        });
    }
    serde_norway::from_value(value)
        .map_err(|error| fail(format!("Invalid template {name}: {error}")))
}

pub(crate) async fn save(ctx: &CommandContext<'_>, name: &str, template: &Template) -> Result<()> {
    let path = path(ctx, name)?;
    let text = serde_norway::to_string(template)
        .map_err(|error| fail(format!("Cannot save template {name}: {error}")))?;
    files::write(ctx, &path, text.as_bytes()).await
}

impl Template {
    pub(crate) fn uses_input(&self) -> bool {
        [&self.prompt, &self.system]
            .into_iter()
            .flatten()
            .any(|text| variables(text).any(|v| v == "input"))
    }

    /// Fill in the prompt and the system prompt, each up to `limit` bytes.
    pub(crate) fn evaluate(
        &self,
        input: &str,
        params: &[(String, String)],
        limit: usize,
    ) -> Result<(String, Option<String>)> {
        let mut values: BTreeMap<&str, String> = BTreeMap::new();
        for (name, value) in &self.defaults {
            let value = value.as_str().map_or_else(|| value.to_string(), Into::into);
            values.insert(name, value);
        }
        for (name, value) in params {
            values.insert(name, value.clone());
        }
        values.insert("input", input.to_string());
        let fill = |text: &Option<String>| -> Result<Option<String>> {
            text.as_deref()
                .map(|t| interpolate(t, &values, limit))
                .transpose()
        };
        let system = fill(&self.system)?;
        let prompt = fill(&self.prompt)?.filter(|p| !p.is_empty());
        Ok((prompt.unwrap_or_else(|| input.to_string()), system))
    }
}

/// A piece of a Python `string.Template`.
enum Piece<'a> {
    Text(&'a str),
    Variable(&'a str),
    Stray,
}

fn pieces(text: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let Some(after) = rest.strip_prefix('$') else {
            let (text, tail) = rest.split_at(rest.find('$').unwrap_or(rest.len()));
            rest = tail;
            return Some(Piece::Text(text));
        };
        if let Some(tail) = after.strip_prefix('$') {
            rest = tail;
            return Some(Piece::Text("$"));
        }
        let (body, braced) = match after.strip_prefix('{') {
            Some(body) => (body, true),
            None => (after, false),
        };
        let end = body
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(body.len());
        let (name, tail) = body.split_at(end);
        let tail = if braced {
            tail.strip_prefix('}')
        } else {
            Some(tail)
        };
        match tail {
            Some(tail) if name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') => {
                rest = tail;
                Some(Piece::Variable(name))
            }
            _ => {
                rest = after;
                Some(Piece::Stray)
            }
        }
    })
}

fn variables(text: &str) -> impl Iterator<Item = &str> {
    pieces(text).filter_map(|piece| match piece {
        Piece::Variable(name) => Some(name),
        _ => None,
    })
}

fn interpolate(text: &str, values: &BTreeMap<&str, String>, limit: usize) -> Result<String> {
    let mut missing: Vec<&str> = variables(text)
        .filter(|name| !values.contains_key(name))
        .collect();
    missing.dedup();
    if !missing.is_empty() {
        return Err(fail(format!("Missing variables: {}", missing.join(", "))));
    }
    let mut out = String::new();
    for piece in pieces(text) {
        let text = match piece {
            Piece::Text(text) => text,
            Piece::Variable(name) => &values[name],
            Piece::Stray => {
                return Err(fail("Invalid placeholder in template, write $$ for a $"));
            }
        };
        // THREAT[TM-LLM-003]: a small template can repeat a large value.
        if out.len() + text.len() > limit {
            return Err(fail(format!(
                "The template expands to more than the {limit} bytes one call may send"
            )));
        }
        out.push_str(text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fill(text: &str, values: &[(&str, &str)]) -> Option<String> {
        let values = values.iter().map(|(k, v)| (*k, v.to_string())).collect();
        interpolate(text, &values, 20).ok()
    }

    #[test]
    fn placeholders_follow_python_string_template() {
        let v = [("a", "1"), ("_b2", "$a")];
        assert_eq!(fill("$a ${a}x $$a é$a", &v).as_deref(), Some("1 1x $a é1"));
        // A value is not expanded again.
        assert_eq!(fill("$_b2", &v).as_deref(), Some("$a"));
        for bad in ["$", "$ a", "${a", "${}", "$1", "$missing"] {
            assert_eq!(fill(bad, &v), None, "{bad}");
        }
        // TM-LLM-003: up to 20 bytes here.
        assert!(fill(&"$a".repeat(20), &v).is_some());
        assert_eq!(fill(&"$a".repeat(21), &v), None);
    }
}
