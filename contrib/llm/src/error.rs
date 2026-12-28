//! Failures of the command, and what a script may read about them.

use everruns_contracts::secret_scrub::scrub_secrets;
use everruns_contracts::{AgentLoopError, LlmErrorKind};

/// Longest provider message shown to a script.
const MAX_DETAIL_CHARS: usize = 500;

pub(crate) enum Failure {
    /// Text for stderr and an exit code, as llm (Click) has them.
    Message { text: String, exit_code: i32 },
    /// An error the shell handles: a closed pipe, a spent budget.
    Shell(bashkit::Error),
}

pub(crate) type Result<T> = std::result::Result<T, Failure>;

impl From<bashkit::Error> for Failure {
    fn from(error: bashkit::Error) -> Self {
        Self::Shell(error)
    }
}

/// `Error: ...` with exit code 1.
pub(crate) fn fail(message: impl std::fmt::Display) -> Failure {
    Failure::Message {
        text: format!("Error: {message}\n"),
        exit_code: 1,
    }
}

/// A provider failure as the script sees it.
///
/// THREAT[TM-LLM-001]: provider messages can hold parts of a key and names of
/// internal hosts. Only a rejected request keeps its text, since the script has
/// to correct it, and that text is scrubbed. The host gets the full message
/// through `on_call`.
pub(crate) fn provider_failure(error: &AgentLoopError, model: &str) -> Failure {
    if error.is_request_too_large() {
        return fail(format!("The prompt is too long for {model}"));
    }
    match error {
        AgentLoopError::Configuration(message) => fail(scrubbed(message)),
        AgentLoopError::Llm(llm) if llm.kind == LlmErrorKind::InvalidRequest => {
            fail(scrubbed(&api_message(&llm.message)))
        }
        AgentLoopError::Llm(llm)
            if matches!(
                llm.kind,
                LlmErrorKind::Other | LlmErrorKind::MalformedResponse
            ) =>
        {
            fail(format!("The call to {model} failed"))
        }
        _ => fail(error.user_facing_message()),
    }
}

/// The sentence in `Vendor API error (400): {"error":{"message":"..."}}`.
fn api_message(text: &str) -> String {
    let sentence = text.find('{').and_then(|start| {
        let body: serde_json::Value = serde_json::from_str(&text[start..]).ok()?;
        let message = body.pointer("/error/message").or(body.get("message"))?;
        Some(message.as_str()?.to_string())
    });
    sentence.unwrap_or_else(|| text.to_string())
}

fn scrubbed(message: &str) -> String {
    let message = scrub_secrets(message);
    if message.chars().count() <= MAX_DETAIL_CHARS {
        return message;
    }
    let cut: String = message.chars().take(MAX_DETAIL_CHARS).collect();
    format!("{cut}...")
}

/// The reason in a filesystem error, without its "io error:" prefix.
pub(crate) fn reason(error: &bashkit::Error) -> String {
    match error {
        bashkit::Error::Io(error) => match error.kind() {
            std::io::ErrorKind::NotFound => "No such file or directory".into(),
            _ => error.to_string(),
        },
        error => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_errors_are_shown_as_their_sentence() {
        let body = r#"X API error (400): {"error":{"message":"Bad image","code":1},"id":"r"}"#;
        assert_eq!(api_message(body), "Bad image");
        assert_eq!(api_message("no {json} here"), "no {json} here");
        assert_eq!(api_message(r#"e {"error":"x"}"#), r#"e {"error":"x"}"#);
    }
}
