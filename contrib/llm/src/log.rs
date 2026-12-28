//! Prompts and replies, one JSON object per line in `logs.jsonl`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use bashkit::CommandContext;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;
use crate::files::{self, AttachmentRef};

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub id: String,
    pub conversation_id: String,
    pub datetime_utc: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, Value>,
    #[serde(default)]
    pub system: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Value>,
    pub response: String,
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub duration_ms: u64,
}

pub(crate) fn path(ctx: &CommandContext<'_>) -> PathBuf {
    files::user_dir(ctx).join("logs.jsonl")
}

pub(crate) fn off_path(ctx: &CommandContext<'_>) -> PathBuf {
    files::user_dir(ctx).join("logs-off")
}

/// All entries, oldest first.
pub(crate) async fn read(ctx: &CommandContext<'_>) -> Result<Vec<Entry>> {
    let path = path(ctx);
    let text = files::read_own(ctx, &path).await?.unwrap_or_default();
    let mut entries = Vec::new();
    let mut damaged = 0;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str(line) {
            Ok(entry) => entries.push(entry),
            Err(_) => damaged += 1,
        }
    }
    if damaged > 0 {
        let path = path.display();
        crate::cli::note(
            ctx,
            &format!("Warning: skipped {damaged} damaged lines in {path}\n"),
        )
        .await?;
    }
    Ok(entries)
}

pub(crate) async fn append(ctx: &CommandContext<'_>, entry: &Entry) -> bashkit::Result<()> {
    let path = path(ctx);
    let mut line =
        serde_json::to_vec(entry).map_err(|error| bashkit::Error::Internal(error.to_string()))?;
    line.push(b'\n');
    files::make_parent(ctx, &path).await?;
    ctx.fs.append_file(&path, &line).await
}

/// Content of the first (or last) fenced code block, as `llm -x` finds it.
pub(crate) fn fenced_block(text: &str, last: bool) -> Option<&str> {
    let mut found = None;
    let mut open: Option<(&str, usize)> = None;
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let bare = line.strip_suffix('\n').unwrap_or(line);
        let bare = bare.strip_suffix('\r').unwrap_or(bare);
        match open {
            Some((fence, content)) if bare.trim_end_matches(' ') == fence => {
                found = Some(&text[content..start]);
                if !last {
                    return found;
                }
                open = None;
            }
            Some(_) => {}
            None => {
                let language = bare.trim_start_matches('`');
                let fence = &bare[..bare.len() - language.len()];
                let is_word = language.chars().all(|c| c.is_alphanumeric() || c == '_');
                if fence.len() >= 3 && is_word && line.ends_with('\n') {
                    open = Some((fence, offset));
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::fenced_block;

    #[test]
    fn finds_fenced_blocks() {
        let text = "a\n```py\none\n```\nb\n````\n```\ntwo\n```\n````  ";
        assert_eq!(fenced_block(text, false), Some("one\n"));
        assert_eq!(fenced_block(text, true), Some("```\ntwo\n```\n"));
        for none in ["", "```", "```\nopen", "x ```\na\n```", "``\na\n``"] {
            assert_eq!(fenced_block(none, false), None, "{none:?}");
        }
        assert_eq!(fenced_block("```\r\na\r\n```\r\n", false), Some("a\r\n"));
    }
}
