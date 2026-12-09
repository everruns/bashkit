//! Compact JSON in the field order mcpfs prints.
//!
//! mcpfs decodes replies into rmcp structs and re-serializes them, so its
//! compact output follows rmcp's struct field order (`resultType`, `content`,
//! `structuredContent`, `isError`, `_meta`; content blocks tagged `type`
//! first). `serde_json::Value` here sorts keys, so the few shapes mcpfs prints
//! verbatim are written with an explicit order.
//! Pretty output re-parses into a sorted `Value` in mcpfs too, so it needs no
//! ordering. Keys an rmcp struct does not declare are dropped, as rmcp's
//! decoder drops them; a content block of an unknown type keeps every key.

use serde_json::{Map, Value};

const CALL_TOOL_RESULT: &[&str] = &[
    "resultType",
    "content",
    "structuredContent",
    "isError",
    "_meta",
];
const TEXT: &[&str] = &["type", "text", "_meta", "annotations"];
const MEDIA: &[&str] = &["type", "data", "mimeType", "_meta", "annotations"];
const EMBEDDED: &[&str] = &["type", "resource", "_meta", "annotations"];
const RESOURCE_LINK: &[&str] = &[
    "type",
    "uri",
    "name",
    "title",
    "description",
    "mimeType",
    "size",
    "icons",
    "_meta",
    "annotations",
];
const RESOURCE_CONTENTS: &[&str] = &["uri", "mimeType", "text", "blob", "_meta"];

#[derive(Clone, Copy)]
enum Shape {
    Plain,
    CallToolResult,
    ContentList,
    ContentBlock,
    ResourceContents,
    ResourceContentsList,
}

/// `CallToolResult` as rmcp serializes it.
pub(crate) fn call_tool_result(value: &Value) -> Vec<u8> {
    encode(value, Shape::CallToolResult)
}

/// A `content` array as rmcp serializes it.
pub(crate) fn content_list(value: &Value) -> Vec<u8> {
    encode(value, Shape::ContentList)
}

/// A multipart `resources/read` `contents` array as rmcp serializes it.
pub(crate) fn resource_contents_list(value: &Value) -> Vec<u8> {
    encode(value, Shape::ResourceContentsList)
}

fn encode(value: &Value, shape: Shape) -> Vec<u8> {
    let mut out = Vec::new();
    write(&mut out, value, shape);
    out
}

fn write(out: &mut Vec<u8>, value: &Value, shape: Shape) {
    match (value, shape) {
        (Value::Array(items), Shape::ContentList | Shape::ResourceContentsList) => {
            let inner = if matches!(shape, Shape::ContentList) {
                Shape::ContentBlock
            } else {
                Shape::ResourceContents
            };
            out.push(b'[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                write(out, item, inner);
            }
            out.push(b']');
        }
        (Value::Object(map), Shape::CallToolResult) => {
            write_object(out, map, CALL_TOOL_RESULT, true, |key| match key {
                "content" => Shape::ContentList,
                _ => Shape::Plain,
            });
        }
        (Value::Object(map), Shape::ContentBlock) => {
            let (order, strict) = match map.get("type").and_then(Value::as_str) {
                Some("text") => (TEXT, true),
                Some("image" | "audio") => (MEDIA, true),
                Some("resource") => (EMBEDDED, true),
                Some("resource_link") => (RESOURCE_LINK, true),
                _ => (&["type"][..], false),
            };
            write_object(out, map, order, strict, |key| match key {
                "resource" => Shape::ResourceContents,
                _ => Shape::Plain,
            });
        }
        (Value::Object(map), Shape::ResourceContents) => {
            write_object(out, map, RESOURCE_CONTENTS, true, |_| Shape::Plain);
        }
        _ => out.extend_from_slice(value.to_string().as_bytes()),
    }
}

fn write_object(
    out: &mut Vec<u8>,
    map: &Map<String, Value>,
    order: &[&str],
    strict: bool,
    child: impl Fn(&str) -> Shape,
) {
    out.push(b'{');
    let mut first = true;
    let mut field = |out: &mut Vec<u8>, key: &str, value: &Value| {
        if !first {
            out.push(b',');
        }
        first = false;
        out.extend_from_slice(Value::String(key.to_owned()).to_string().as_bytes());
        out.push(b':');
        write(out, value, child(key));
    };
    for key in order {
        if let Some(value) = map.get(*key) {
            field(out, key, value);
        }
    }
    for (key, value) in map {
        if !strict && !order.contains(&key.as_str()) {
            field(out, key, value);
        }
    }
    out.push(b'}');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn call_tool_result_follows_rmcp_field_order() {
        let value = json!({
            "isError": true,
            "structuredContent": {"b": 1, "a": 2},
            "resultType": "complete",
            "content": [{"type": "text", "text": "x"}, {"mimeType": "image/png", "data": "AQI=", "type": "image"}],
        });
        assert_eq!(
            String::from_utf8(call_tool_result(&value)).unwrap(),
            r#"{"resultType":"complete","content":[{"type":"text","text":"x"},{"type":"image","data":"AQI=","mimeType":"image/png"}],"structuredContent":{"a":2,"b":1},"isError":true}"#
        );
    }

    #[test]
    fn undeclared_keys_are_dropped_except_in_unknown_blocks() {
        let value = json!([{"z": 1, "uri": "u", "text": "t", "a": 0}]);
        assert_eq!(
            String::from_utf8(resource_contents_list(&value)).unwrap(),
            r#"[{"uri":"u","text":"t"}]"#
        );
        let value = json!([{"z": 1, "type": "future", "a": 0}]);
        assert_eq!(
            String::from_utf8(content_list(&value)).unwrap(),
            r#"[{"type":"future","a":0,"z":1}]"#
        );
    }
}
