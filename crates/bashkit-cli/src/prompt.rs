// What a prompt says and when it goes on to the next line. Shared by the line
// editor (interactive.rs) and by the container shell (crates/bashkit-sh), whose
// WASI build has no editor.

use std::borrow::Cow;
use std::path::Path;

pub const DEFAULT_PS1: &str = "\\u@bashkit:\\w\\$ ";
pub const DEFAULT_PS2: &str = "> ";

// --- Incomplete input detection ---

pub fn is_incomplete_input(err_msg: &str) -> bool {
    let lower = err_msg.to_lowercase();
    lower.contains("unterminated")
        || lower.contains("unexpected end of input")
        || lower.contains("unexpected eof")
        || lower.contains("unexpected end of file")
        || lower.contains("syntax error: empty")
        || lower.contains("expected 'fi'")
        || lower.contains("expected 'done'")
        || lower.contains("expected 'esac'")
        || lower.contains("expected '}' to close brace group")
}

// --- PS1 prompt expansion ---

pub fn expand_ps1(ps1: &str, state: &bashkit::ShellStateView) -> String {
    let mut out = String::with_capacity(ps1.len());
    let mut chars = ps1.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('u') => {
                    out.push_str(state.env.get("USER").map(|s| s.as_str()).unwrap_or("user"));
                }
                Some('h') => {
                    let host = state
                        .env
                        .get("HOSTNAME")
                        .map(|s| s.as_str())
                        .unwrap_or("bashkit");
                    // \h = short hostname (up to first '.')
                    if let Some(dot) = host.find('.') {
                        out.push_str(&host[..dot]);
                    } else {
                        out.push_str(host);
                    }
                }
                Some('H') => {
                    out.push_str(
                        state
                            .env
                            .get("HOSTNAME")
                            .map(|s| s.as_str())
                            .unwrap_or("bashkit"),
                    );
                }
                Some('w') => {
                    let cwd = state.cwd.display().to_string();
                    let home = state.env.get("HOME").map(|s| s.as_str()).unwrap_or("");
                    if !home.is_empty() && cwd.starts_with(home) {
                        out.push('~');
                        out.push_str(&cwd[home.len()..]);
                    } else {
                        out.push_str(&cwd);
                    }
                }
                Some('W') => {
                    let cwd = state.cwd.display().to_string();
                    if cwd == "/" {
                        out.push('/');
                    } else {
                        out.push_str(
                            Path::new(&cwd)
                                .file_name()
                                .map(|s| s.to_string_lossy())
                                .unwrap_or(Cow::Borrowed("/"))
                                .as_ref(),
                        );
                    }
                }
                Some('$') => {
                    let uid = state
                        .env
                        .get("EUID")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(1000);
                    out.push(if uid == 0 { '#' } else { '$' });
                }
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('a') => out.push('\x07'),
                Some('e') => out.push('\x1b'),
                Some('[') => {
                    // \[ ... \] — non-printing sequence (for ANSI codes)
                    // Pass through to terminal but don't count for width
                    out.push('\x01'); // RL_PROMPT_START_IGNORE
                }
                Some(']') => {
                    out.push('\x02'); // RL_PROMPT_END_IGNORE
                }
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}
