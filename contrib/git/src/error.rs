//! How a git command fails.

use std::fmt;

/// A failure inside one git command.
#[derive(Debug)]
pub(crate) enum GitError {
    /// Ends this command with a message on stderr and an exit code.
    Exit { code: i32, message: String },
    /// The request's budget ran out, or it was cancelled. Ends the script, as
    /// it does for every other command.
    Shell(bashkit::Error),
    /// The reader of our output went away (`git log | head`).
    BrokenPipe,
}

pub(crate) type Res<T> = std::result::Result<T, GitError>;

impl GitError {
    /// `fatal: ...`, exit 128.
    pub(crate) fn fatal(message: impl fmt::Display) -> Self {
        Self::Exit {
            code: 128,
            message: format!("fatal: {message}\n"),
        }
    }

    /// `error: ...`, with the given exit code.
    pub(crate) fn error(code: i32, message: impl fmt::Display) -> Self {
        Self::Exit {
            code,
            message: format!("error: {message}\n"),
        }
    }

    /// A failure of the file system says only why; add what and where.
    pub(crate) fn about(self, what: &str, path: &str) -> Self {
        match &self {
            Self::Exit { message, .. }
                if message.starts_with("fatal: Unable to create '") || !message.contains(path) =>
            {
                let text = self.text();
                Self::error(
                    1,
                    format!(
                        "{what} {path}: {}",
                        text.rsplit("': ").next().unwrap_or(&text)
                    ),
                )
            }
            _ => self,
        }
    }

    /// `NAME@{N}` with more steps back than the log has. Upstream ends right
    /// there, whatever else the command would say to a bad name.
    pub(crate) fn no_such_entry(&self) -> bool {
        let text = self.text();
        text.starts_with("log for ") && (text.contains(" only has ") || text.ends_with(" is empty"))
    }

    /// Exit with `code` and print nothing more.
    pub(crate) fn silent(code: i32) -> Self {
        Self::Exit {
            code,
            message: String::new(),
        }
    }

    /// The text without its `fatal: ` or `error: ` prefix.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Exit { message, .. } => {
                let text = message.trim_end();
                text.strip_prefix("fatal: ")
                    .or_else(|| text.strip_prefix("error: "))
                    .unwrap_or(text)
                    .to_string()
            }
            Self::Shell(error) => error.to_string(),
            Self::BrokenPipe => "broken pipe".into(),
        }
    }

    /// Whether the command may go on without what failed.
    pub(crate) fn is_recoverable(&self) -> bool {
        matches!(self, Self::Exit { .. })
    }
}

impl From<bashkit::Error> for GitError {
    fn from(error: bashkit::Error) -> Self {
        match error {
            bashkit::Error::Io(io) => io.into(),
            // An HTTP failure ends the command, not the script.
            bashkit::Error::Network(message) => Self::fatal(message),
            other => Self::Shell(other),
        }
    }
}

impl From<std::io::Error> for GitError {
    fn from(io: std::io::Error) -> Self {
        if io.kind() == std::io::ErrorKind::BrokenPipe {
            return Self::BrokenPipe;
        }
        Self::fatal(reason(&io))
    }
}

/// The reason as git prints it. Never a host path or a debug shape.
pub(crate) fn reason(io: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match io.kind() {
        NotFound => "No such file or directory".into(),
        PermissionDenied => "Permission denied".into(),
        AlreadyExists => "File exists".into(),
        IsADirectory => "Is a directory".into(),
        NotADirectory => "Not a directory".into(),
        DirectoryNotEmpty => "Directory not empty".into(),
        ReadOnlyFilesystem => "Read-only file system".into(),
        _ => io.to_string(),
    }
}

macro_rules! fatal {
    ($($arg:tt)*) => { $crate::error::GitError::fatal(format!($($arg)*)) };
}
macro_rules! bail {
    ($($arg:tt)*) => { return Err($crate::error::GitError::fatal(format!($($arg)*))) };
}
pub(crate) use {bail, fatal};
