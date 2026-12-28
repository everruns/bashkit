//! HTTP headers of protocol revision 2026-07-28 for Streamable HTTP.
//!
//! Every request repeats its method, its `params.name` and the arguments that
//! the server marked with `x-mcp-header` as headers, so that proxies can route
//! it without reading the body. Servers reject a request whose headers and
//! body differ, and clients must drop a tool or event type whose marks are
//! invalid.

use std::collections::HashSet;

use anyhow::{Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;

const ANNOTATION: &str = "x-mcp-header";

/// Arguments to repeat as headers: path in the arguments, header name.
pub(crate) type HeaderFields = Vec<(Vec<String>, String)>;

/// The marked properties of an input schema.
pub(crate) fn header_fields(schema: &Value) -> Result<HeaderFields> {
    let mut fields = Vec::new();
    collect(schema, Some(&mut Vec::new()), &mut fields)?;
    let mut seen = HashSet::new();
    for (_, header) in &fields {
        ensure!(
            seen.insert(header.to_ascii_lowercase()),
            "duplicate {ANNOTATION} {header}"
        );
    }
    Ok(fields)
}

/// Follow `properties` from the root. A mark anywhere else is invalid, so
/// `path` is `None` once the walk leaves that chain.
// Recursion is bounded by the JSON parser's depth limit (128).
fn collect(
    schema: &Value,
    path: Option<&mut Vec<String>>,
    fields: &mut HeaderFields,
) -> Result<()> {
    let object = match schema {
        Value::Object(object) => object,
        Value::Array(items) => {
            return items
                .iter()
                .try_for_each(|item| collect(item, None, fields));
        }
        _ => return Ok(()),
    };
    if let Some(header) = object.get(ANNOTATION) {
        let Some(path) = path.as_ref().filter(|path| !path.is_empty()) else {
            bail!("{ANNOTATION} must mark a property reached through properties alone");
        };
        ensure!(
            matches!(
                object.get("type").and_then(Value::as_str),
                Some("string" | "integer" | "boolean")
            ),
            "{ANNOTATION} requires a string, integer or boolean"
        );
        // THREAT[TM-MCP-014]: the server picks the name; only token characters
        // pass, and the prefix keeps it away from every other header.
        let Some(token) = header
            .as_str()
            .filter(|token| !token.is_empty() && token.bytes().all(is_tchar))
        else {
            bail!("invalid {ANNOTATION} {header}");
        };
        fields.push((path.to_vec(), format!("Mcp-Param-{token}")));
    }
    let mut path = path;
    for (key, value) in object {
        match key.as_str() {
            // Instance data, not subschemas.
            ANNOTATION | "default" | "const" | "enum" | "examples" => {}
            "properties" | "$defs" | "definitions" | "dependentSchemas" | "patternProperties" => {
                for (name, schema) in value.as_object().into_iter().flatten() {
                    match &mut path {
                        Some(path) if key == "properties" => {
                            path.push(name.clone());
                            collect(schema, Some(path), fields)?;
                            path.pop();
                        }
                        _ => collect(schema, None, fields)?,
                    }
                }
            }
            _ => collect(value, None, fields)?,
        }
    }
    Ok(())
}

fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// The headers that `fields` call for, given a request's arguments.
pub(crate) fn argument_headers<'a>(
    fields: &'a HeaderFields,
    arguments: &'a Value,
) -> impl Iterator<Item = (String, String)> + 'a {
    fields.iter().filter_map(move |(path, header)| {
        let value = path
            .iter()
            .try_fold(arguments, |value, key| value.get(key))?;
        let text = match value {
            Value::String(text) => encode(text),
            Value::Number(_) | Value::Bool(_) => value.to_string(),
            _ => return None,
        };
        Some((header.clone(), text))
    })
}

/// `text` as a header value: as it is when that is safe, else in the Base64
/// form of the specification.
// THREAT[TM-MCP-014]: no control character or line break reaches a header.
pub(crate) fn encode(text: &str) -> String {
    let plain = text.bytes().all(|byte| matches!(byte, b' '..=b'~'))
        && text.trim() == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    if plain {
        text.to_owned()
    } else {
        format!("=?base64?{}?=", STANDARD.encode(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_are_encoded_as_in_the_specification() {
        for (text, header) in [
            ("us-west1", "us-west1"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            assert_eq!(encode(text), header);
        }
    }

    #[test]
    fn marked_arguments_become_headers() {
        let fields = header_fields(&json!({"properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "page": {"properties": {"size": {"type": "integer", "x-mcp-header": "Size"}}},
            "dry": {"type": "boolean", "x-mcp-header": "Dry"},
            "note": {"type": "string", "default": {"x-mcp-header": "not a schema"}},
        }}))
        .unwrap();
        let arguments = json!({"region": "eu\r\nX: 1", "page": {"size": 7}, "dry": null});
        let mut headers: Vec<_> = argument_headers(&fields, &arguments).collect();
        headers.sort();
        assert_eq!(
            headers,
            [
                (
                    "Mcp-Param-Region".to_string(),
                    "=?base64?ZXUNClg6IDE=?=".to_string()
                ),
                ("Mcp-Param-Size".to_string(), "7".to_string()),
            ]
        );
    }

    #[test]
    fn invalid_marks_are_rejected() {
        for schema in [
            json!({"x-mcp-header": "Root", "type": "string"}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": ""}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A: 1\r\nB"}}}),
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}),
            json!({"properties": {"a": {"items": {"type": "string", "x-mcp-header": "A"}}}}),
            json!({"anyOf": [{"properties": {"a": {"type": "string", "x-mcp-header": "A"}}}]}),
            json!({"properties": {
                "a": {"type": "string", "x-mcp-header": "A"},
                "b": {"type": "string", "x-mcp-header": "a"},
            }}),
        ] {
            assert!(header_fields(&schema).is_err(), "{schema}");
        }
    }
}
