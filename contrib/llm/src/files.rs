//! Files of the command: its directory, fragments and attachments.

use std::path::{Path, PathBuf};

use base64::Engine;
use bashkit::{CommandContext, vfs_join};
use everruns_contracts::LlmContentPart;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, fail, reason};

/// llm's user directory, where llm itself has it on Linux.
pub(crate) fn user_dir(ctx: &CommandContext<'_>) -> PathBuf {
    let set = |name: &str| ctx.env.get(name).filter(|value| !value.is_empty());
    if let Some(path) = set("LLM_USER_PATH") {
        return vfs_join(ctx.cwd, path);
    }
    let config = match set("XDG_CONFIG_HOME") {
        Some(path) => vfs_join(ctx.cwd, path),
        None => vfs_join(ctx.cwd, set("HOME").map_or("/", String::as_str)).join(".config"),
    };
    config.join("io.datasette.llm")
}

/// Bytes one call may still take in.
#[derive(Clone)]
pub(crate) struct InputBudget {
    left: usize,
    limit: usize,
}

impl InputBudget {
    pub(crate) fn new(limit: usize) -> Self {
        Self { left: limit, limit }
    }

    pub(crate) fn take(&mut self, bytes: usize) -> Result<()> {
        match self.left.checked_sub(bytes) {
            Some(left) => {
                self.left = left;
                Ok(())
            }
            None => Err(fail(format!(
                "The input is larger than the {} bytes one call may send",
                self.limit
            ))),
        }
    }
}

/// Longest JSON printed at once.
const MAX_JSON_BYTES: usize = 64 * 1024 * 1024;

/// `value` as indented JSON with a final newline.
///
/// THREAT[TM-LLM-003]: each level of nesting indents every line below it, so
/// the text can be a hundred times larger than what the script wrote.
pub(crate) fn pretty(value: &impl Serialize) -> Result<Vec<u8>> {
    pretty_within(value, MAX_JSON_BYTES)
}

fn pretty_within(value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    struct Limited(Vec<u8>, usize);
    impl std::io::Write for Limited {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len() + bytes.len() > self.1 {
                return Err(std::io::ErrorKind::FileTooLarge.into());
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = Limited(Vec::new(), limit);
    serde_json::to_writer_pretty(&mut out, value)
        .map_err(|_| fail(format!("The JSON is larger than {limit} bytes")))?;
    out.0.push(b'\n');
    Ok(out.0)
}

pub(crate) async fn read_stdin(
    ctx: &CommandContext<'_>,
    budget: &mut InputBudget,
) -> Result<Vec<u8>> {
    let mut all = Vec::new();
    while let Some(chunk) = ctx.stdin.read_chunk().await? {
        budget.take(chunk.len())?;
        all.extend_from_slice(&chunk);
    }
    Ok(all)
}

/// Read a file the script named.
pub(crate) async fn read_input(
    ctx: &CommandContext<'_>,
    name: &str,
    budget: &mut InputBudget,
) -> Result<Vec<u8>> {
    // THREAT[TM-LLM-002]: no URL is fetched here or handed to a provider.
    if name.contains("://") {
        return Err(fail(format!(
            "URLs are not supported, download the file first: curl -o FILE {name}"
        )));
    }
    let path = vfs_join(ctx.cwd, name);
    let cannot = |error: bashkit::Error| fail(format!("Cannot read {name}: {}", reason(&error)));
    let size = ctx.fs.stat(&path).await.map_err(cannot)?.size;
    // Refuse a large file before its content is in memory.
    budget.take(usize::try_from(size).unwrap_or(usize::MAX))?;
    let bytes = ctx.fs.read_file(&path).await.map_err(cannot)?;
    budget.take(bytes.len().saturating_sub(size as usize))?;
    Ok(bytes)
}

/// Text of each fragment, in order.
pub(crate) async fn read_fragments(
    ctx: &CommandContext<'_>,
    names: &[String],
    budget: &mut InputBudget,
) -> Result<Vec<String>> {
    let mut texts = Vec::new();
    for name in names {
        let bytes = if name == "-" {
            read_stdin(ctx, budget).await?
        } else {
            read_input(ctx, name, budget).await?
        };
        texts.push(String::from_utf8(bytes).map_err(|_| {
            fail(format!(
                "Fragment {name} is not text, attach it with -a instead"
            ))
        })?);
    }
    Ok(texts)
}

/// Write a file in the user directory, making the directory if needed.
pub(crate) async fn write(ctx: &CommandContext<'_>, path: &Path, content: &[u8]) -> Result<()> {
    make_parent(ctx, path)
        .await
        .map_err(|error| cannot_write(path, &error))?;
    ctx.fs
        .write_file(path, content)
        .await
        .map_err(|error| cannot_write(path, &error))
}

pub(crate) async fn make_parent(ctx: &CommandContext<'_>, path: &Path) -> bashkit::Result<()> {
    match path.parent() {
        Some(parent) => ctx.fs.mkdir(parent, true).await,
        None => Ok(()),
    }
}

fn cannot_write(path: &Path, error: &bashkit::Error) -> crate::error::Failure {
    fail(format!(
        "Cannot write {}: {}",
        path.display(),
        reason(error)
    ))
}

/// Read a file of the user directory. `None` if it does not exist.
pub(crate) async fn read_own(ctx: &CommandContext<'_>, path: &Path) -> Result<Option<String>> {
    let failed = |error: bashkit::Error| {
        fail(format!(
            "Cannot read {}: {}",
            path.display(),
            reason(&error)
        ))
    };
    if !ctx.fs.exists(path).await.map_err(failed)? {
        return Ok(None);
    }
    let bytes = ctx.fs.read_file(path).await.map_err(failed)?;
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// An attachment as the log refers to it. The content is stored beside the log
/// under its hash, so that a continued conversation can send it again.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AttachmentRef {
    #[serde(rename = "type")]
    pub mime: String,
    pub id: String,
}

pub(crate) struct Attachment {
    pub mime: String,
    pub content: Vec<u8>,
    pub filename: Option<String>,
}

impl Attachment {
    pub(crate) async fn read(
        ctx: &CommandContext<'_>,
        name: &str,
        mime: Option<&str>,
        budget: &mut InputBudget,
    ) -> Result<Self> {
        let content = if name == "-" {
            read_stdin(ctx, budget).await?
        } else {
            read_input(ctx, name, budget).await?
        };
        let mime = match mime.or_else(|| sniff(&content)) {
            // It goes into a data URL, so it must not be able to end the header.
            Some(mime) if is_mime(mime) => mime.to_ascii_lowercase(),
            Some(mime) => return Err(fail(format!("Invalid mimetype '{mime}'"))),
            None => {
                return Err(fail(format!(
                    "Could not determine the mimetype of {}, use --at PATH MIMETYPE, \
                     or -f for a text file",
                    if name == "-" { "stdin" } else { name }
                )));
            }
        };
        let filename = Path::new(name)
            .file_name()
            .filter(|_| name != "-")
            .map(|name| name.to_string_lossy().into_owned());
        Ok(Self {
            mime,
            content,
            filename,
        })
    }

    pub(crate) fn reference(&self) -> AttachmentRef {
        let id = Sha256::digest(&self.content)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        AttachmentRef {
            mime: self.mime.clone(),
            id,
        }
    }

    pub(crate) fn part(&self) -> LlmContentPart {
        let data = base64::engine::general_purpose::STANDARD.encode(&self.content);
        let url = format!("data:{};base64,{data}", self.mime);
        match self.mime.split('/').next() {
            Some("image") => LlmContentPart::image(url),
            Some("audio") => LlmContentPart::audio(url),
            _ => LlmContentPart::file(url, self.filename.clone()),
        }
    }
}

/// Path of stored attachment content. `None` for an id that is not a hash,
/// which only an edited log can have.
pub(crate) fn stored_attachment(user_dir: &Path, id: &str) -> Option<PathBuf> {
    let is_hash = id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit());
    is_hash.then(|| user_dir.join("attachments").join(id))
}

fn is_mime(mime: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    mime.split_once('/')
        .is_some_and(|(kind, sub)| part(kind) && part(sub))
}

fn sniff(content: &[u8]) -> Option<&'static str> {
    let riff = |kind: &[u8]| content.starts_with(b"RIFF") && content.get(8..12) == Some(kind);
    Some(match content {
        c if c.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
        c if c.starts_with(b"\xff\xd8\xff") => "image/jpeg",
        c if c.starts_with(b"GIF8") => "image/gif",
        c if c.starts_with(b"%PDF-") => "application/pdf",
        c if c.starts_with(b"ID3") || c.starts_with(b"\xff\xfb") => "audio/mpeg",
        _ if riff(b"WEBP") => "image/webp",
        _ if riff(b"WAVE") => "audio/wav",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TM-LLM-003: small nested JSON can indent to a large text.
    #[test]
    fn indented_json_is_bounded() {
        let mut value = serde_json::json!(vec![0; 1000]);
        assert!(pretty_within(&value, 10_000).is_ok());
        for _ in 0..100 {
            value = serde_json::json!([value]);
        }
        assert!(value.to_string().len() < 10_000);
        assert!(pretty_within(&value, 10_000).is_err());
    }
}
