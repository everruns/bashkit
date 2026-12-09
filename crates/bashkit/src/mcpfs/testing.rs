//! Deterministic in-process MCP server for tests, examples and parity runs.
//!
//! A Rust port of mcpfs `tests/mcp_server.py` (Apache-2.0, Copyright (c) 2026
//! OpenAI): same catalog, same `--fixture-name` variants, same replies, so
//! scripts produce the bytes real mcpfs prints against the Python original
//! (checked by the parity corpus). Watch, stall, corruption and other
//! failure-injection modes of the original are not ported.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::client::{McpClient, McpError};

const SKILL: &str = "skill://org/demo/SKILL.md";
const NATIVE: &str = "repo://team/manual/SKILL.md";
const DYNAMIC: &str = "skill://live/SKILL.md";
const WATCHED: &str = "cache://fixture/shared";
const OTHER_WATCHED: &str = "cache://fixture/default";

/// The mcpfs test fixture as an [`McpClient`].
pub struct FixtureClient {
    name: String,
    files: HashMap<String, String>,
    reads: Mutex<HashMap<String, u64>>,
    calls: Mutex<Vec<String>>,
    requests: Mutex<Vec<String>>,
}

impl FixtureClient {
    /// `name` is the fixture's `--fixture-name` (empty for the default server).
    pub fn new(name: &str) -> Self {
        let doc = "---\nname: demo\ndescription: Fixture skill\n---\n# Demo\n";
        let mut files = HashMap::from([
            (SKILL.to_string(), doc.to_string()),
            (
                "skill://org/demo/ref/a.txt".to_string(),
                "support\n".to_string(),
            ),
            (NATIVE.to_string(), "# Native\n".to_string()),
        ]);
        if !name.is_empty() {
            files.insert(SKILL.into(), format!("{doc}Server: {name}\n"));
            files.insert(
                "skill://org/demo/ref/a.txt".into(),
                format!("Support: {name}\n"),
            );
            files.insert(
                format!("skill://org/{name}_only/SKILL.md"),
                format!("---\nname: {name}_only\ndescription: Fixture skill\n---\n"),
            );
        }
        Self {
            name: name.into(),
            files,
            reads: Mutex::default(),
            calls: Mutex::default(),
            requests: Mutex::default(),
        }
    }

    /// Tool names called so far, in order.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// JSON-RPC methods requested so far, in order.
    pub fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn caps() -> Value {
        json!({
            "resources": {},
            "tools": {},
            "extensions": {"io.modelcontextprotocol/skills": {"directoryRead": true}},
        })
    }

    fn cache() -> Map<String, Value> {
        let Value::Object(map) =
            json!({"resultType": "complete", "ttlMs": 0, "cacheScope": "private"})
        else {
            unreachable!()
        };
        map
    }

    fn with_cache(fields: Value) -> Value {
        let mut map = Self::cache();
        if let Value::Object(fields) = fields {
            map.extend(fields);
        }
        Value::Object(map)
    }

    fn skill(&self, uri: &str, files: &[&str]) -> Value {
        let manifest: Vec<Value> = files
            .iter()
            .map(|file| {
                let data = self.files[*file].as_bytes();
                json!({
                    "uri": file,
                    "size": data.len(),
                    "digest": format!("sha256:{}", super::hex(&Sha256::digest(data))),
                })
            })
            .collect();
        let parts: Vec<&str> = uri.split('/').collect();
        json!({
            "uri": uri,
            "frontmatter": {"name": parts[parts.len() - 2], "description": "Fixture skill"},
            "resources": manifest,
        })
    }

    fn resource(uri: &str) -> Value {
        json!({"uri": uri, "name": uri.rsplit('/').next().unwrap_or(uri)})
    }

    fn missing(method: &str) -> McpError {
        McpError::Rpc {
            code: McpError::METHOD_NOT_FOUND,
            message: format!("'{method}'"),
            data: None,
        }
    }

    fn dispatch(&self, method: &str, params: &Value) -> Result<Value, McpError> {
        let cursor = params.get("cursor").and_then(Value::as_str);
        Ok(match method {
            "initialize" => json!({
                "protocolVersion": "2025-11-25",
                "capabilities": Self::caps(),
                "serverInfo": {"name": "fixture", "version": "1"},
            }),
            "resources/list" => match cursor {
                None => Self::with_cache(json!({
                    "resources": [{
                        "uri": "foo://a/b/c",
                        "name": "Nested guide",
                        "description": "Paginated resource note",
                        "mimeType": "text/plain",
                    }],
                    "nextCursor": "r2",
                })),
                Some(_) => {
                    let uris = [
                        "foo://a/b",
                        "foo://a/blob",
                        "foo://a/multi",
                        "foo://a/../odd?x/a",
                        "foo://a/unreadable",
                        WATCHED,
                        "cache://fixture/zero",
                        "cache://fixture/short",
                        OTHER_WATCHED,
                    ];
                    Self::with_cache(json!({
                        "resources": uris.iter().map(|u| Self::resource(u)).collect::<Vec<_>>(),
                    }))
                }
            },
            "skills/list" => match cursor {
                None => Self::with_cache(json!({
                    "skills": [self.skill(SKILL, &[SKILL, "skill://org/demo/ref/a.txt"])],
                    "nextCursor": "s2",
                })),
                Some(_) => {
                    let mut skills = vec![
                        self.skill(NATIVE, &[NATIVE]),
                        json!({
                            "uri": DYNAMIC,
                            "frontmatter": {"name": "live", "description": "dynamic"},
                            "resources": "dynamic",
                        }),
                    ];
                    if !self.name.is_empty() {
                        let unique = format!("skill://org/{}_only/SKILL.md", self.name);
                        skills.push(self.skill(&unique, &[&unique]));
                    }
                    Self::with_cache(json!({"skills": skills}))
                }
            },
            "resources/directory/read" => match params["uri"].as_str() {
                Some("skill://live") => Self::with_cache(json!({
                    "resources": [
                        Self::resource(DYNAMIC),
                        {"uri": "skill://live/refs", "name": "refs", "mimeType": "inode/directory"},
                    ],
                })),
                Some("skill://live/refs") => Self::with_cache(json!({
                    "resources": [{"uri": "skill://live/refs/today", "name": "today", "mimeType": "text/plain"}],
                })),
                _ => return Err(Self::missing(method)),
            },
            "tools/list" => {
                let mut names: Vec<String> = match cursor {
                    None => vec!["do_stuff".into()],
                    Some(_) => ["bad/tool", "lookup", "fail", "rpc_error", "result_format"]
                        .map(String::from)
                        .to_vec(),
                };
                if !self.name.is_empty() && cursor.is_some() {
                    names.push(format!("{}_only", self.name));
                }
                let schema = json!({
                    "type": "object",
                    "properties": {
                        "value": {"type": "string"},
                        "foo": {"type": "integer", "description": "An item count."},
                        "enabled": {"type": "boolean"},
                        "pretty": {"type": "boolean"},
                    },
                });
                let tools: Vec<Value> = names
                    .iter()
                    .map(|name| {
                        let mut tool = json!({
                            "name": name,
                            "description": "Return the arguments",
                            "inputSchema": if name == "bad/tool" {
                                json!({"type": "object", "properties": {}})
                            } else {
                                schema.clone()
                            },
                        });
                        if name != "result_format" {
                            tool["outputSchema"] = schema.clone();
                        }
                        if ["lookup", "fail", "rpc_error"].contains(&name.as_str()) {
                            tool["annotations"] = json!({"readOnlyHint": true});
                        }
                        tool
                    })
                    .collect();
                let mut result = Self::with_cache(json!({"tools": tools}));
                if cursor.is_none() {
                    result["nextCursor"] = json!("t2");
                }
                result
            }
            "resources/read" => self.read(params["uri"].as_str().unwrap_or_default())?,
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                self.calls
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(name.to_string());
                if name == "rpc_error" {
                    return Err(Self::missing("tool rpc error"));
                }
                let arguments = params["arguments"].clone();
                if name == "result_format" {
                    let mut result = json!({"resultType": "complete"});
                    let extra = match arguments["value"].as_str() {
                        Some("null") => {
                            json!({"structuredContent": null, "content": [{"type": "text", "text": "fallback"}]})
                        }
                        Some("string") => {
                            json!({"structuredContent": "first\nsecond", "content": [{"type": "text", "text": "fallback"}]})
                        }
                        Some("text") => {
                            json!({"content": [{"type": "text", "text": "first\nsecond\r\nlast"}]})
                        }
                        Some("annotated") => {
                            json!({"content": [{"type": "text", "text": "note", "annotations": {"audience": ["user"]}}]})
                        }
                        Some("mixed") => {
                            json!({"content": [{"type": "text", "text": "first\nsecond"}, {"type": "image", "data": "AQI=", "mimeType": "image/png"}]})
                        }
                        other => return Err(Self::missing(other.unwrap_or("value"))),
                    };
                    if let (Value::Object(result), Value::Object(extra)) = (&mut result, extra) {
                        result.extend(extra);
                    }
                    return Ok(result);
                }
                let text = if self.name.is_empty() {
                    name.to_string()
                } else {
                    format!("{}:{name}", self.name)
                };
                let structured = if self.name.is_empty() {
                    arguments
                } else {
                    let mut args = arguments;
                    args["fixture"] = json!(text);
                    args
                };
                json!({
                    "resultType": "complete",
                    "isError": name == "fail",
                    "content": [{"type": "text", "text": text}],
                    "structuredContent": structured,
                })
            }
            _ => return Err(Self::missing(method)),
        })
    }

    fn read(&self, uri: &str) -> Result<Value, McpError> {
        if uri.starts_with("cache://") {
            let count = {
                let mut reads = self.reads.lock().unwrap_or_else(|p| p.into_inner());
                let n = reads.entry(uri.to_string()).or_default();
                *n += 1;
                *n
            };
            let text = if self.name.is_empty() {
                count.to_string()
            } else {
                format!("{}:{count}", self.name)
            };
            let mut hints = Self::cache();
            hints.insert("ttlMs".into(), json!(30000));
            if uri.ends_with("/zero") {
                hints.insert("ttlMs".into(), json!(0));
            } else if uri.ends_with("/short") {
                hints.insert("ttlMs".into(), json!(40));
            } else if uri.ends_with("/default") {
                hints.remove("ttlMs");
            }
            hints.insert(
                "contents".into(),
                json!([{"uri": uri, "text": text, "mimeType": "text/plain"}]),
            );
            return Ok(Value::Object(hints));
        }
        if uri.ends_with("unreadable") {
            return Err(Self::missing(uri));
        }
        let part = if uri.ends_with("/blob") {
            let bytes: Vec<u8> = (0..40).flat_map(|_| 0..=255u8).collect();
            json!({"uri": uri, "blob": STANDARD.encode(bytes), "mimeType": "application/octet-stream"})
        } else if uri.ends_with("/multi") {
            return Ok(Self::with_cache(
                json!({"contents": [{"uri": uri, "text": "one"}, {"uri": uri, "text": "two"}]}),
            ));
        } else {
            let text = self
                .files
                .get(uri)
                .cloned()
                .unwrap_or_else(|| format!("{uri}\n"));
            json!({"uri": uri, "text": text})
        };
        Ok(Self::with_cache(json!({"contents": [part]})))
    }
}

#[async_trait]
impl McpClient for FixtureClient {
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        self.requests
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(method.to_string());
        self.dispatch(method, &params)
    }
}
