mod help;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};

use super::MAX_TOOL_INPUT;

// Use literal shell words for paths and case patterns, including quotes.
pub(crate) fn shell_word(script: &mut Vec<u8>, bytes: &[u8]) {
    script.push(b'\'');
    for &byte in bytes {
        if byte == b'\'' {
            script.extend_from_slice(b"'\\''");
        } else {
            script.push(byte);
        }
    }
    script.push(b'\'');
}

const HELP_LIMIT: usize = 64 * 1024;
const OPTION_LIMIT: usize = 64 * 1024;

/// Return the encoded shell-word length when it fits in the supplied space.
pub(crate) fn quoted_len(bytes: &[u8], limit: usize) -> Option<usize> {
    if bytes.len() > limit {
        return None;
    }
    let size = 2 + bytes.len() + 3 * bytes.iter().filter(|&&b| b == b'\'').count();
    (size <= limit).then_some(size)
}

fn option_table(fields: &BTreeMap<&str, String>, fallback: &str, limit: usize) -> Option<Vec<u8>> {
    let mut table = Vec::new();
    for (&key, hint) in fields {
        if !is_option_name(key) || hint == fallback {
            continue;
        }
        let remaining = limit - table.len();
        let size = quoted_len(key.as_bytes(), remaining)?
            + b") value_type=".len()
            + quoted_len(hint.as_bytes(), remaining)?
            + b" ;;\n".len();
        if size > remaining {
            return None;
        }
        shell_word(&mut table, key.as_bytes());
        table.extend_from_slice(b") value_type=");
        shell_word(&mut table, hint.as_bytes());
        table.extend_from_slice(b" ;;\n");
    }
    let remaining = limit - table.len();
    if b"*) value_type=".len() + quoted_len(fallback.as_bytes(), remaining)? + b" ;;\n".len()
        > remaining
    {
        return None;
    }
    table.extend_from_slice(b"*) value_type=");
    shell_word(&mut table, fallback.as_bytes());
    table.extend_from_slice(b" ;;\n");
    Some(table)
}

pub(crate) fn script(executable: &Path, name: &str, desc: &Value) -> Vec<u8> {
    script_with_limits(executable, name, desc, HELP_LIMIT, OPTION_LIMIT)
}

/// The `subscribe` script of an event type: the option grammar of a tool,
/// with options of its own. mcpfs has no counterpart.
pub(crate) fn subscribe_script(executable: &Path, name: &str, desc: &Value) -> Vec<u8> {
    let options = help::option_types(&desc["inputSchema"], OPTION_LIMIT);
    let table = options
        .as_ref()
        .and_then(|options| option_table(&options.fields, &options.fallback, OPTION_LIMIT));
    let mut out = b"#!/bin/bash\n".to_vec();
    help::write_subscribe_header(
        &mut out,
        name,
        desc,
        options.as_ref().filter(|_| table.is_some()),
        HELP_LIMIT,
    );
    out.extend_from_slice(b"\n# --- Executable logic ---\ndriver=");
    shell_word(&mut out, executable.as_os_str().as_encoded_bytes());
    write_value_types(&mut out, table.as_deref());
    out.extend_from_slice(include_bytes!("events/subscribe.sh"));
    out
}

fn write_value_types(out: &mut Vec<u8>, table: Option<&[u8]>) {
    out.extend_from_slice(b"\nset_value_type() {\n  case \"$1\" in\n");
    out.extend_from_slice(table.unwrap_or(b"*) value_type='json-only' ;;\n"));
    out.extend_from_slice(b"  esac\n}\n");
}

fn script_with_limits(
    executable: &Path,
    name: &str,
    desc: &Value,
    help_limit: usize,
    option_limit: usize,
) -> Vec<u8> {
    let input = &desc["inputSchema"];
    let default_empty = help::defaults_to_empty_object(input);
    let options = help::option_types(input, option_limit);
    let table = options
        .as_ref()
        .and_then(|options| option_table(&options.fields, &options.fallback, option_limit));
    let mut out = b"#!/bin/bash\n".to_vec();
    help::write_header(
        &mut out,
        name,
        desc,
        default_empty,
        options.as_ref().filter(|_| table.is_some()),
        help_limit,
    );
    out.extend_from_slice(b"\n# --- Executable logic ---\ndriver=");
    shell_word(&mut out, executable.as_os_str().as_encoded_bytes());
    out.extend_from_slice(if default_empty {
        b"\ndefault_stdin=--stdin-or-empty"
    } else {
        b"\ndefault_stdin=-"
    });
    write_value_types(&mut out, table.as_deref());
    out.extend_from_slice(include_bytes!("tool.sh"));
    out
}

fn is_option_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['=', '\0'])
}

// Decode each value separately so even quotes, newlines and commas are always data.
fn option_value(name: &str, hint: &str, text: &str) -> Result<Value> {
    ensure!(hint != "forbidden", "unknown option --{name}");
    if hint == "string" {
        return Ok(Value::String(text.into()));
    }
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        let kind = help::json_type(&value);
        if hint == "auto"
            || hint.split('|').any(|allowed| {
                allowed == kind
                    || (allowed == "number" && value.is_number())
                    || (allowed == "integer" && value.as_f64().is_some_and(|n| n.fract() == 0.0))
            })
        {
            return Ok(value);
        }
    }
    if hint == "auto" || hint.split('|').any(|kind| kind == "string") {
        return Ok(Value::String(text.into()));
    }
    bail!(
        "--{name} expects a JSON value of type {}",
        hint.replace('|', " or ")
    )
}

fn named_input(fields: &[String]) -> Result<Vec<u8>> {
    let (fields, remainder) = fields.as_chunks::<3>();
    ensure!(
        remainder.is_empty() && !fields.is_empty(),
        "invalid named arguments"
    );
    let mut object = Map::new();
    for [name, hint, value] in fields {
        let (name, hint, value) = (name.as_str(), hint.as_str(), value.as_str());
        ensure!(!object.contains_key(name), "duplicate option --{name}");
        object.insert(name.into(), option_value(name, hint, value)?);
    }
    Ok(serde_json::to_vec(&object)?)
}

/// Whether [`input`] needs standard input for `args`.
pub(crate) fn reads_stdin(args: &[String]) -> bool {
    matches!(args, [arg] if arg == "-" || arg == "--stdin-or-empty")
}

/// Encode `mcpfs invoke` arguments as one JSON object. `stdin` is the
/// command's standard input (read when the arguments ask for it).
pub(crate) fn input(args: &[String], input: &[u8]) -> Result<Vec<u8>> {
    if args.is_empty() {
        return Ok(b"{}".to_vec());
    }
    if let [mode, fields @ ..] = args
        && mode == "--fields"
    {
        let bytes = named_input(fields)?;
        ensure!(bytes.len() <= MAX_TOOL_INPUT, "tool arguments exceed 8 MiB");
        return Ok(bytes);
    }
    let default_empty = matches!(args, [arg] if arg == "--stdin-or-empty");
    let stdin = default_empty || matches!(args, [arg] if arg == "-");
    let bytes = if stdin {
        input[..input.len().min(MAX_TOOL_INPUT + 1)].to_vec()
    } else {
        let [arg] = args else {
            bail!("expected one JSON object or - for stdin")
        };
        arg.as_bytes().to_vec()
    };
    ensure!(bytes.len() <= MAX_TOOL_INPUT, "tool arguments exceed 8 MiB");
    if default_empty && bytes.is_empty() {
        return Ok(b"{}".to_vec());
    }
    if stdin && bytes.iter().all(u8::is_ascii_whitespace) {
        bail!("expected a JSON object on stdin; use {{}} for a call with no arguments");
    }
    serde_json::from_slice::<Map<String, Value>>(&bytes).context(if stdin {
        "expected a JSON object on stdin"
    } else {
        "expected a JSON object"
    })?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
