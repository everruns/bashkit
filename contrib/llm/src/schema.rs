//! JSON Schemas: llm's short notation, and what providers require of a schema.

use everruns_contracts::structured_output::ResponseFormat;
use serde_json::{Map, Value, json};

use crate::log::fenced_block;

/// Parse `name, age int, bio: a short bio`.
pub(crate) fn from_dsl(text: &str) -> Result<Value, String> {
    let separator = if text.contains('\n') { '\n' } else { ',' };
    let mut properties = Map::new();
    for field in text
        .split(separator)
        .map(str::trim)
        .filter(|f| !f.is_empty())
    {
        let (info, description) = field.split_once(':').unwrap_or((field, ""));
        let mut words = info.split_whitespace();
        let name = words.next().ok_or_else(|| {
            format!("Invalid schema DSL: field '{field}' is missing a name before ':'")
        })?;
        let kind = match words.next() {
            None | Some("str") => "string",
            Some("int") => "integer",
            Some("float") => "number",
            Some("bool") => "boolean",
            Some(other) => {
                return Err(format!(
                    "Invalid schema DSL: unknown type '{other}' for field '{name}'"
                ));
            }
        };
        let mut property = json!({ "type": kind });
        if !description.trim().is_empty() {
            property["description"] = json!(description.trim());
        }
        if properties.insert(name.to_string(), property).is_some() {
            return Err(format!("Invalid schema DSL: duplicate field name '{name}'"));
        }
    }
    let required: Vec<&String> = properties.keys().collect();
    Ok(json!({ "type": "object", "required": required, "properties": properties }))
}

/// The schema for several results: an object with an `items` array.
pub(crate) fn multi(schema: Value) -> Value {
    json!({
        "type": "object",
        "properties": { "items": { "type": "array", "items": schema } },
        "required": ["items"],
    })
}

/// The request format for `schema`. Providers want every object closed, and
/// strict mode wants every property required.
pub(crate) fn response_format(mut schema: Value) -> ResponseFormat {
    let strict = close_objects(&mut schema);
    let format = ResponseFormat::json_schema("output", schema);
    if strict { format } else { format.non_strict() }
}

/// Instruction for a driver that cannot enforce a schema.
pub(crate) fn instruction(schema: &Value) -> String {
    format!(
        "Reply with one JSON value that matches this JSON Schema, and nothing else: \
         no explanation and no code fence.\n\n{schema}"
    )
}

/// The JSON in a reply to [`instruction`], checked against the schema.
pub(crate) fn checked(schema: &Value, reply: &str) -> Result<String, String> {
    let text = reply.trim();
    let parse = |text: &str| serde_json::from_str::<Value>(text);
    let value = match (parse(text), fenced_block(text, false)) {
        (Err(_), Some(block)) => parse(block),
        (result, _) => result,
    };
    let value = value.map_err(|_| "it is not JSON".to_string())?;
    check(schema, &value, "the reply")?;
    Ok(value.to_string())
}

/// Check the keywords that decide the shape of a value: what a script reads
/// with jq must be there and have its type. Other keywords are left to the
/// model; only a provider that enforces schemas guarantees those.
fn check(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Some(schema) = schema.as_object() else {
        return Ok(());
    };
    let is = |kind: &Value| match kind.as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        Some("number") => value.is_number(),
        // JSON Schema counts 1.0 as an integer.
        Some("integer") => value.as_f64().is_some_and(|n| n.fract() == 0.0),
        _ => true,
    };
    let typed = match schema.get("type") {
        Some(Value::Array(kinds)) => kinds.iter().any(is),
        Some(kind) => is(kind),
        None => true,
    };
    if !typed {
        return Err(format!("{at} is not of type {}", schema["type"]));
    }
    if let Some(Value::Array(allowed)) = schema.get("enum")
        && !allowed.contains(value)
    {
        return Err(format!("{at} is not one of the allowed values"));
    }
    if let Some(object) = value.as_object() {
        let required = schema.get("required").and_then(Value::as_array);
        let mut names = required.into_iter().flatten().filter_map(Value::as_str);
        if let Some(name) = names.find(|name| !object.contains_key(*name)) {
            return Err(format!("{at} has no '{name}'"));
        }
        if let Some(Value::Object(properties)) = schema.get("properties") {
            for (name, property) in properties {
                if let Some(value) = object.get(name) {
                    check(property, value, &format!("'{name}'"))?;
                }
            }
        }
    }
    if let (Some(items), Some(values)) = (schema.get("items"), value.as_array()) {
        for value in values {
            check(items, value, &format!("an item of {at}"))?;
        }
    }
    Ok(())
}

/// Add the missing `additionalProperties: false`. Returns whether the schema
/// then fits strict mode.
fn close_objects(schema: &mut Value) -> bool {
    match schema {
        Value::Array(items) => close_all(items.iter_mut()),
        Value::Object(map) => {
            let mut strict = true;
            if let Some(Value::Object(properties)) = map.get("properties") {
                let required = map.get("required").and_then(Value::as_array);
                strict = properties.keys().all(|name| {
                    required.is_some_and(|r| r.iter().any(|v| v.as_str() == Some(name)))
                });
                let open = map
                    .entry("additionalProperties")
                    .or_insert(Value::Bool(false));
                strict &= *open == Value::Bool(false);
            }
            for (key, value) in map.iter_mut() {
                strict &= match (key.as_str(), value) {
                    // Maps from a name to a schema: the names are not keywords.
                    ("properties" | "$defs" | "definitions", Value::Object(named)) => {
                        close_all(named.values_mut())
                    }
                    ("enum" | "const" | "default" | "examples", _) => true,
                    (_, value) => close_objects(value),
                };
            }
            strict
        }
        _ => true,
    }
}

/// Not `Iterator::all`, which would stop at the first optional property and
/// leave the objects after it open.
fn close_all<'a>(schemas: impl Iterator<Item = &'a mut Value>) -> bool {
    schemas.map(close_objects).filter(|strict| !strict).count() == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsl_matches_llm() {
        let schema = from_dsl("name, age int, bio: short bio").unwrap();
        // Output of `llm schemas dsl` from llm 0.38.
        assert_eq!(
            schema,
            json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "age": {"type": "integer"},
                    "bio": {"type": "string", "description": "short bio"}
                },
                "required": ["name", "age", "bio"]
            })
        );
        assert_eq!(
            from_dsl("a: x, y\nb float: z").unwrap()["properties"],
            json!({
                "a": {"type": "string", "description": "x, y"},
                "b": {"type": "number", "description": "z"}
            })
        );
        for bad in ["a date", ": no name", "a, a"] {
            assert!(from_dsl(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn objects_are_closed_at_every_level_and_names_are_not_keywords() {
        let mut schema = multi(json!({
            "type": "object",
            // A property that is called like a keyword.
            "properties": {"properties": {"type": "string"}, "enum": {"type": "object",
                "properties": {"x": {"type": "integer"}}, "required": ["x"]}},
            "required": ["properties", "enum"]
        }));
        assert!(close_objects(&mut schema));
        assert_eq!(schema["additionalProperties"], false);
        let item = &schema["properties"]["items"]["items"];
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(item["properties"]["enum"]["additionalProperties"], false);
        assert_eq!(item["properties"]["properties"], json!({"type": "string"}));
    }

    #[test]
    fn prompted_replies_are_checked() {
        let schema = multi(from_dsl("name, age int").unwrap());
        let good = r#"{"items":[{"name":"Rex","age":4}]}"#;
        assert_eq!(checked(&schema, good).unwrap(), good);
        let fenced = format!("Here it is:\n```json\n{good}\n```\n");
        assert_eq!(checked(&schema, &fenced).unwrap(), good);
        for (reply, reason) in [
            ("Sorry, no.", "it is not JSON"),
            ("[]", "the reply is not of type \"object\""),
            (r#"{"items":{}}"#, "'items' is not of type \"array\""),
            (
                r#"{"items":[{"name":"Rex"}]}"#,
                "an item of 'items' has no 'age'",
            ),
            (
                r#"{"items":[{"name":"Rex","age":4.5}]}"#,
                "'age' is not of type \"integer\"",
            ),
        ] {
            assert_eq!(checked(&schema, reply).unwrap_err(), reason, "{reply}");
        }
        let kinds = json!({"type": ["string", "null"], "enum": ["a", null]});
        assert!(checked(&kinds, "null").is_ok());
        assert!(checked(&kinds, "\"b\"").is_err());
        assert!(checked(&kinds, "1").is_err());
    }

    #[test]
    fn optional_and_open_schemas_are_not_strict() {
        let optional = json!({"type": "object", "properties": {"a": {}}});
        assert!(!close_objects(&mut optional.clone()));
        let open =
            json!({"properties": {"a": {}}, "required": ["a"], "additionalProperties": true});
        assert!(!close_objects(&mut open.clone()));
    }
}
