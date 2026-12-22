//! `mcp=` kwarg: MCP servers mounted as files (core feature `mcpfs`).
//!
//! Decisions:
//! - One plain-dict option set, same names as the Rust API and the Node
//!   binding: `[{"path": "/mcp", "servers": [...], "single": bool,
//!   "tool_timeout_seconds": float, "resource_timeout_seconds": float}]`, each
//!   server `{"name", "url", "bearer"?, "headers"?, "resources"?}` or
//!   `{"name", "request": callable}`.
//! - `bearer` / `headers` become credential-injection rules scoped to the
//!   server URL, so the secret never enters the sandbox.
//! - A server URL is added to the network allowlist only when the caller did
//!   not pass `network=`; with `network=`, the caller's allowlist is final.
//! - `request` callables are synchronous (`request(method, params) -> dict`),
//!   like lazy file providers. Raising an exception with integer `code`
//!   reports a JSON-RPC error; any other exception is a transport error.
//! - Native only: the Pyodide build has no `mcpfs` feature.

use std::sync::Arc;

use bashkit::{
    Credential, McpClient, McpError, McpLimits, McpMount, McpServer, NetworkAllowlist, async_trait,
};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};

/// Host-callback MCP client: calls a Python function per request.
struct PyMcpClient {
    request: Py<PyAny>,
}

#[async_trait]
impl McpClient for PyMcpClient {
    async fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, McpError> {
        Python::attach(|py| {
            let json = py
                .import("json")
                .map_err(|e| McpError::Transport(e.to_string()))?;
            let params = json
                .call_method1("loads", (params.to_string(),))
                .map_err(|e| McpError::Transport(e.to_string()))?;
            let result = match self.request.bind(py).call1((method, params)) {
                Ok(result) => result,
                Err(err) => {
                    let value = err.value(py);
                    let message = value.str().map(|s| s.to_string()).unwrap_or_default();
                    return Err(
                        match value.getattr("code").and_then(|c| c.extract::<i64>()) {
                            Ok(code) => McpError::Rpc {
                                code,
                                message,
                                data: None,
                            },
                            Err(_) => McpError::Transport(message),
                        },
                    );
                }
            };
            if result.hasattr("__await__").unwrap_or(false) {
                return Err(McpError::Transport(
                    "mcp request callable must be synchronous (returned an awaitable)".into(),
                ));
            }
            let text: String = json
                .call_method1("dumps", (result,))
                .and_then(|s| s.extract())
                .map_err(|e| McpError::Transport(format!("mcp request result: {e}")))?;
            serde_json::from_str(&text).map_err(|e| McpError::Transport(e.to_string()))
        })
    }
}

struct PyMcpServer {
    name: String,
    source: Source,
    resources: Vec<String>,
}

enum Source {
    Url {
        url: String,
        credential: Option<Credential>,
    },
    Request(Py<PyAny>),
}

struct PyMcpMount {
    path: String,
    single: bool,
    limits: McpLimits,
    servers: Vec<PyMcpServer>,
}

/// Parsed `mcp=` kwarg, kept on the object so `reset()` can rebuild it.
pub(crate) struct PyMcpConfig {
    mounts: Vec<PyMcpMount>,
}

impl PyMcpConfig {
    fn mounts(&self, py: Python<'_>) -> Vec<(String, McpMount)> {
        self.mounts
            .iter()
            .map(|m| {
                let servers = m.servers.iter().map(|s| {
                    let server = match &s.source {
                        Source::Url { url, .. } => McpServer::http(&s.name, url),
                        Source::Request(f) => McpServer::client(
                            &s.name,
                            Arc::new(PyMcpClient {
                                request: f.clone_ref(py),
                            }),
                        ),
                    };
                    s.resources
                        .iter()
                        .fold(server, |server, uri| server.resource(uri))
                });
                let mount = if m.single {
                    let mut servers = servers;
                    McpMount::single(servers.next().expect("validated: one server"))
                } else {
                    servers.fold(McpMount::new(), McpMount::server)
                };
                (m.path.clone(), mount.limits(m.limits.clone()))
            })
            .collect()
    }

    /// Mount every server on `builder`. `network_configured`: the caller
    /// passed `network=`, so server URLs are not added to the allowlist.
    pub(crate) fn apply(
        &self,
        py: Python<'_>,
        mut builder: bashkit::BashBuilder,
        network_configured: bool,
    ) -> bashkit::BashBuilder {
        let urls: Vec<&str> = self
            .mounts
            .iter()
            .flat_map(|m| &m.servers)
            .filter_map(|s| match &s.source {
                Source::Url { url, .. } => Some(url.as_str()),
                Source::Request(_) => None,
            })
            .collect();
        if !network_configured && !urls.is_empty() {
            builder = builder.network(NetworkAllowlist::new().allow_many(urls.iter().copied()));
        }
        for server in self.mounts.iter().flat_map(|m| &m.servers) {
            if let Source::Url {
                url,
                credential: Some(credential),
            } = &server.source
            {
                builder = builder.credential(url, credential.clone());
            }
        }
        for (path, mount) in self.mounts(py) {
            builder = builder.mcp_mount(path, mount);
        }
        builder
    }

    /// Describe the mounts in a `BashTool` prompt (no connections).
    pub(crate) fn apply_tool(
        &self,
        py: Python<'_>,
        mut builder: bashkit::BashToolBuilder,
    ) -> bashkit::BashToolBuilder {
        for (path, mount) in self.mounts(py) {
            builder = builder.mcp_mount(path, mount);
        }
        builder
    }
}

fn get_str(dict: &Bound<'_, PyDict>, key: &str, label: &str) -> PyResult<Option<String>> {
    match dict.get_item(key)? {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => v
            .extract::<String>()
            .map(Some)
            .map_err(|_| PyTypeError::new_err(format!("{label}['{key}'] must be a str"))),
    }
}

fn get_timeout(
    dict: &Bound<'_, PyDict>,
    key: &str,
    label: &str,
) -> PyResult<Option<std::time::Duration>> {
    let Some(value) = dict.get_item(key)?.filter(|v| !v.is_none()) else {
        return Ok(None);
    };
    let seconds: f64 = value
        .extract()
        .map_err(|_| PyTypeError::new_err(format!("{label}['{key}'] must be a number")))?;
    std::time::Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|timeout| !timeout.is_zero())
        .map(Some)
        .ok_or_else(|| {
            PyValueError::new_err(format!(
                "{label}['{key}'] must be a positive number of seconds"
            ))
        })
}

fn check_keys(dict: &Bound<'_, PyDict>, allowed: &[&str], label: &str) -> PyResult<()> {
    for key in dict.keys() {
        let key: String = key.extract()?;
        if !allowed.contains(&key.as_str()) {
            return Err(PyValueError::new_err(format!(
                "{label}: unknown key '{key}' (supported: {})",
                allowed.join(", ")
            )));
        }
    }
    Ok(())
}

fn parse_server(item: &Bound<'_, PyAny>, label: &str) -> PyResult<PyMcpServer> {
    let dict = item
        .cast::<PyDict>()
        .map_err(|_| PyTypeError::new_err(format!("{label} must be a dict")))?;
    check_keys(
        dict,
        &["name", "url", "bearer", "headers", "request", "resources"],
        label,
    )?;
    let name = get_str(dict, "name", label)?
        .ok_or_else(|| PyValueError::new_err(format!("{label} needs 'name'")))?;
    if name.is_empty() || name.contains('/') {
        return Err(PyValueError::new_err(format!(
            "{label}: invalid name '{name}'"
        )));
    }
    let url = get_str(dict, "url", label)?;
    let request = dict.get_item("request")?.filter(|v| !v.is_none());
    let bearer = get_str(dict, "bearer", label)?;
    let headers: Option<Vec<(String, String)>> = match dict.get_item("headers")? {
        Some(v) if !v.is_none() => {
            let d = v
                .cast::<PyDict>()
                .map_err(|_| PyTypeError::new_err(format!("{label}['headers'] must be a dict")))?;
            Some(
                d.extract::<std::collections::HashMap<String, String>>()?
                    .into_iter()
                    .collect(),
            )
        }
        _ => None,
    };
    let resources: Vec<String> = match dict.get_item("resources")? {
        Some(v) if !v.is_none() => v.extract()?,
        _ => Vec::new(),
    };
    let source = match (url, request) {
        (Some(url), None) => {
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err(PyValueError::new_err(format!(
                    "{label}['url'] must be an http(s) URL"
                )));
            }
            let credential = match (bearer, headers) {
                (Some(_), Some(_)) => {
                    return Err(PyValueError::new_err(format!(
                        "{label}: pass 'bearer' or 'headers', not both"
                    )));
                }
                (Some(token), None) => Some(Credential::bearer(token)),
                (None, Some(headers)) => Some(Credential::headers(headers)),
                (None, None) => None,
            };
            Source::Url { url, credential }
        }
        (None, Some(request)) => {
            if !request.is_callable() {
                return Err(PyTypeError::new_err(format!(
                    "{label}['request'] must be callable"
                )));
            }
            if bearer.is_some() || headers.is_some() {
                return Err(PyValueError::new_err(format!(
                    "{label}: 'bearer'/'headers' apply to 'url' servers only"
                )));
            }
            Source::Request(request.unbind())
        }
        _ => {
            return Err(PyValueError::new_err(format!(
                "{label} needs exactly one of 'url' or 'request'"
            )));
        }
    };
    Ok(PyMcpServer {
        name,
        source,
        resources,
    })
}

/// Parse the `mcp=` kwarg.
pub(crate) fn parse_mcp_config(mcp: Option<&Bound<'_, PyList>>) -> PyResult<Option<PyMcpConfig>> {
    let Some(list) = mcp else {
        return Ok(None);
    };
    let mut mounts = Vec::new();
    for (i, item) in list.iter().enumerate() {
        let label = format!("mcp[{i}]");
        let dict = item
            .cast::<PyDict>()
            .map_err(|_| PyTypeError::new_err(format!("{label} must be a dict")))?;
        check_keys(
            dict,
            &[
                "path",
                "servers",
                "single",
                "tool_timeout_seconds",
                "resource_timeout_seconds",
            ],
            &label,
        )?;
        let mut limits = McpLimits::default();
        if let Some(timeout) = get_timeout(dict, "tool_timeout_seconds", &label)? {
            limits.tool_timeout = timeout;
        }
        if let Some(timeout) = get_timeout(dict, "resource_timeout_seconds", &label)? {
            limits.resource_timeout = timeout;
        }
        let path = get_str(dict, "path", &label)?.ok_or_else(|| {
            PyValueError::new_err(format!("{label} needs 'path' (there is no default)"))
        })?;
        if !path.starts_with('/') {
            return Err(PyValueError::new_err(format!(
                "{label}['path'] must be absolute"
            )));
        }
        let single: bool = match dict.get_item("single")? {
            Some(v) if !v.is_none() => v.extract()?,
            _ => false,
        };
        let servers_obj = dict
            .get_item("servers")?
            .ok_or_else(|| PyValueError::new_err(format!("{label} needs 'servers'")))?;
        let servers_list = servers_obj
            .cast::<PyList>()
            .map_err(|_| PyTypeError::new_err(format!("{label}['servers'] must be a list")))?;
        let servers = servers_list
            .iter()
            .enumerate()
            .map(|(j, s)| parse_server(&s, &format!("{label}['servers'][{j}]")))
            .collect::<PyResult<Vec<_>>>()?;
        if servers.is_empty() {
            return Err(PyValueError::new_err(format!(
                "{label}['servers'] must not be empty"
            )));
        }
        if single && servers.len() != 1 {
            return Err(PyValueError::new_err(format!(
                "{label}: 'single' needs exactly one server"
            )));
        }
        mounts.push(PyMcpMount {
            path,
            single,
            limits,
            servers,
        });
    }
    Ok(Some(PyMcpConfig { mounts }))
}
