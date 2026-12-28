//! mcpfs mounts (feature `mcpfs`): parity with real mcpfs, laziness,
//! isolation, limits.
//!
//! Parity: `tests/mcpfs_parity/corpus.sh` ran under real mcpfs over FUSE
//! against upstream `tests/mcp_server.py` (`record.sh`); the goldens hold its
//! stdout and exit codes. Here the same corpus runs in Bashkit against the
//! Rust port of that fixture.

use std::sync::Arc;
use std::time::Duration;

use bashkit::mcpfs::testing::FixtureClient;
use bashkit::{Bash, McpLimits, McpMount, McpServer};

const CORPUS: &str = include_str!("../mcpfs_parity/corpus.sh");

fn single(client: Arc<dyn bashkit::McpClient>) -> Bash {
    Bash::builder()
        .mcp_mount(
            "/mnt/mcp",
            McpMount::single(McpServer::client("demo", client)),
        )
        .build()
}

fn multi() -> Bash {
    Bash::builder()
        .mcp_mount(
            "/mnt/mcp",
            McpMount::new()
                .server(McpServer::client(
                    "alpha",
                    Arc::new(FixtureClient::new("alpha")),
                ))
                .server(McpServer::client(
                    "beta",
                    Arc::new(FixtureClient::new("beta")),
                )),
        )
        .build()
}

/// Split golden output into `### case` sections for readable failures.
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix("### ") {
            out.push((name.trim_end().to_string(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
        }
    }
    out
}

async fn assert_parity(mut bash: Bash, mode: &str, golden: &str) {
    let script = format!("MODE={mode}\nset -- /mnt/mcp\n{CORPUS}");
    let result = bash.exec(&script).await.expect("corpus runs");
    let expected = sections(golden);
    let actual = sections(&result.stdout);
    let mut failures = Vec::new();
    for (i, (name, body)) in expected.iter().enumerate() {
        match actual.get(i) {
            Some((got_name, got)) if got_name == name && got == body => {}
            Some((got_name, got)) => failures.push(format!(
                "### {name}\n--- mcpfs\n{body}--- bashkit ({got_name})\n{got}"
            )),
            None => failures.push(format!("### {name}: missing in bashkit output")),
        }
    }
    assert!(
        failures.is_empty() && actual.len() == expected.len(),
        "{} of {} cases differ from mcpfs:\n{}\nstderr:\n{}",
        failures.len(),
        expected.len(),
        failures.join("\n"),
        result.stderr
    );
}

#[tokio::test]
async fn single_server_output_matches_mcpfs() {
    let bash = single(Arc::new(FixtureClient::new("")));
    assert_parity(
        bash,
        "single",
        include_str!("../mcpfs_parity/single.golden"),
    )
    .await;
}

#[tokio::test]
async fn multi_server_output_matches_mcpfs() {
    assert_parity(
        multi(),
        "multi",
        include_str!("../mcpfs_parity/multi.golden"),
    )
    .await;
}

#[tokio::test]
async fn nothing_connects_until_a_script_touches_the_mount() {
    let client = Arc::new(FixtureClient::new(""));
    let mut bash = single(client.clone());
    bash.exec("ls / >/dev/null; ls /mnt; echo hi")
        .await
        .unwrap();
    assert!(client.requests().is_empty(), "{:?}", client.requests());
    bash.exec("ls /mnt/mcp/tools >/dev/null").await.unwrap();
    let discovered = client.requests();
    assert!(
        discovered.contains(&"tools/list".to_string()),
        "{discovered:?}"
    );
    // The catalog is cached: listing again sends nothing.
    bash.exec("ls /mnt/mcp/tools >/dev/null; cat /mnt/mcp/search >/dev/null")
        .await
        .unwrap();
    assert_eq!(client.requests(), discovered);
}

#[tokio::test]
async fn refresh_rediscovers_and_unmount_removes_the_tools() {
    let client = Arc::new(FixtureClient::new(""));
    let mut bash = single(client.clone());
    bash.exec("ls /mnt/mcp/tools >/dev/null").await.unwrap();
    let lists = |c: &FixtureClient| c.requests().iter().filter(|m| *m == "tools/list").count();
    let before = lists(&client);
    bash.refresh_mcp("/mnt/mcp").unwrap();
    bash.exec("ls /mnt/mcp/tools >/dev/null").await.unwrap();
    assert!(lists(&client) > before);

    bash.unmount("/mnt/mcp").unwrap();
    let out = bash.exec("/mnt/mcp/tools/do_stuff --foo 1").await.unwrap();
    assert_ne!(out.exit_code, 0);
    assert!(bash.refresh_mcp("/mnt/mcp").is_err());
}

#[tokio::test]
async fn live_mount_works_like_the_builder() {
    let mut bash = Bash::new();
    bash.mount_mcp(
        "/srv/mcp",
        McpMount::single(McpServer::client("demo", Arc::new(FixtureClient::new("")))),
    )
    .unwrap();
    let out = bash
        .exec("cd /srv/mcp/tools && ./do_stuff --foo 3")
        .await
        .unwrap();
    assert_eq!(out.stdout, "{\"foo\":3}\n", "{}", out.stderr);
}

#[tokio::test]
async fn instances_do_not_share_mounts_or_sessions() {
    let a_client = Arc::new(FixtureClient::new("alpha"));
    let b_client = Arc::new(FixtureClient::new("beta"));
    let mut a = single(a_client.clone());
    let mut b = Bash::new();
    // Same tool path, but `b` has no mount there.
    let out = b
        .exec("mcpfs invoke /mnt/mcp/tools/do_stuff '{}'")
        .await
        .unwrap();
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("mcpfs:"), "{}", out.stderr);
    let mut b2 = single(b_client.clone());
    let out_a = a.exec("/mnt/mcp/tools/do_stuff --foo 1").await.unwrap();
    let out_b = b2.exec("/mnt/mcp/tools/do_stuff --foo 1").await.unwrap();
    assert!(out_a.stdout.contains("alpha:do_stuff"), "{}", out_a.stdout);
    assert!(out_b.stdout.contains("beta:do_stuff"), "{}", out_b.stdout);
    assert!(!a_client.calls().is_empty() && !b_client.calls().is_empty());
}

#[tokio::test]
async fn mount_is_read_only() {
    let mut bash = single(Arc::new(FixtureClient::new("")));
    for cmd in [
        "echo x > /mnt/mcp/tools/do_stuff",
        "touch /mnt/mcp/new",
        "rm /mnt/mcp/search",
        "mkdir /mnt/mcp/resources/x",
        "mv /mnt/mcp/tools/do_stuff /tmp/x",
        "chmod 777 /mnt/mcp/tools/do_stuff",
    ] {
        let out = bash.exec(cmd).await.unwrap();
        assert_ne!(out.exit_code, 0, "{cmd} succeeded");
    }
    let out = bash
        .exec("cat /mnt/mcp/tools/do_stuff | head -1")
        .await
        .unwrap();
    assert_eq!(out.stdout, "#!/bin/bash\n");
}

#[tokio::test]
async fn invoke_rejects_paths_that_are_not_tools() {
    let mut bash = single(Arc::new(FixtureClient::new("")));
    for path in [
        "/mnt/mcp/search",
        "/mnt/mcp/resources/foo/a/b/c",
        "/mnt/mcp/tools",
        "/mnt/mcp/tools/missing",
        "/mnt/mcp/../mcp/../etc/passwd",
        "/etc/passwd",
    ] {
        let out = bash
            .exec(&format!("mcpfs invoke {path} '{{}}'"))
            .await
            .unwrap();
        assert_eq!(out.exit_code, 1, "{path}: {}", out.stdout);
        assert!(out.stdout.is_empty(), "{path}: {}", out.stdout);
    }
    let out = bash.exec("mcpfs; mcpfs bogus x").await.unwrap();
    assert_ne!(out.exit_code, 0);
}

/// A server of the size of Linear's: 150 tools with nested schemas.
struct LargeServer;

#[async_trait::async_trait]
impl bashkit::McpClient for LargeServer {
    async fn request(
        &self,
        method: &str,
        _params: serde_json::Value,
    ) -> Result<serde_json::Value, bashkit::McpError> {
        let property = serde_json::json!({"anyOf": [
            {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
            {"type": "null"},
        ]});
        let properties: serde_json::Map<_, _> = (0..14)
            .map(|i| (format!("option{i}"), property.clone()))
            .collect();
        let tools: Vec<_> = (0..150)
            .map(|i| {
                serde_json::json!({
                    "name": format!("tool{i}"),
                    "description": "Does one thing.",
                    "inputSchema": {"type": "object", "properties": properties},
                })
            })
            .collect();
        Ok(match method {
            "initialize" => serde_json::json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "large", "version": "1"},
            }),
            "tools/list" => serde_json::json!({"tools": tools}),
            _ => serde_json::json!({}),
        })
    }
}

#[tokio::test]
async fn a_large_server_fits_the_default_limits() {
    let mut bash = single(Arc::new(LargeServer));
    let out = bash.exec("ls /mnt/mcp/tools | wc -l").await.unwrap();
    assert_eq!(out.stdout, "150\n", "{}", out.stderr);
}

#[tokio::test]
async fn catalog_limits_fail_closed() {
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mnt/mcp",
            McpMount::single(McpServer::client("demo", Arc::new(FixtureClient::new("")))).limits(
                bashkit::McpLimits {
                    max_nodes: 3,
                    ..Default::default()
                },
            ),
        )
        .build();
    let out = bash.exec("ls /mnt/mcp").await.unwrap();
    assert_ne!(out.exit_code, 0);
    assert!(out.stderr.contains("mcpfs"), "{}", out.stderr);
    // The instance stays usable.
    let out = bash.exec("echo ok").await.unwrap();
    assert_eq!(out.stdout, "ok\n");
}

#[tokio::test]
async fn tool_arguments_are_capped_at_8_mib() {
    let mut bash = single(Arc::new(FixtureClient::new("")));
    let out = bash
        .exec("v=$(printf '%*s' 9000000 '' | tr ' ' a); /mnt/mcp/tools/do_stuff --value \"$v\" | head -c 20")
        .await
        .unwrap();
    assert!(
        !out.stdout.contains("aaaa"),
        "{}",
        &out.stdout[..out.stdout.len().min(80)]
    );
}

#[cfg(feature = "http_client")]
mod http {
    use super::*;
    use bashkit::{
        Credential, HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest,
        McpClient as _, NetworkAllowlist,
    };
    use std::sync::Mutex;

    /// Streamable HTTP server in front of the fixture; records headers.
    struct FixtureHttp {
        fixture: FixtureClient,
        auth: Mutex<Vec<Option<String>>>,
    }

    #[async_trait::async_trait]
    impl HttpTransport for FixtureHttp {
        async fn execute(
            &self,
            request: HttpTransportRequest,
        ) -> Result<HttpResponse, HttpTransportError> {
            let auth = request
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
                .map(|(_, v)| v.clone());
            self.auth.lock().unwrap().push(auth.clone());
            if auth.as_deref() != Some("Bearer secret-token") {
                return Ok(HttpResponse {
                    status: 401,
                    headers: vec![],
                    body: b"unauthorized".to_vec(),
                });
            }
            let body: serde_json::Value =
                serde_json::from_slice(request.body.as_deref().unwrap_or_default()).unwrap();
            let Some(id) = body.get("id").cloned() else {
                return Ok(HttpResponse {
                    status: 202,
                    headers: vec![],
                    body: vec![],
                });
            };
            let reply = match self
                .fixture
                .request(body["method"].as_str().unwrap(), body["params"].clone())
                .await
            {
                Ok(result) => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(bashkit::McpError::Rpc { code, message, .. }) => serde_json::json!({
                    "jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}
                }),
                Err(e) => panic!("{e}"),
            };
            Ok(HttpResponse {
                status: 200,
                headers: vec![
                    ("content-type".into(), "application/json".into()),
                    ("mcp-session-id".into(), "s1".into()),
                ],
                body: serde_json::to_vec(&reply).unwrap(),
            })
        }
    }

    fn transport() -> Arc<FixtureHttp> {
        Arc::new(FixtureHttp {
            fixture: FixtureClient::new(""),
            auth: Mutex::new(Vec::new()),
        })
    }

    const URL: &str = "https://mcp.example.com/mcp";

    /// Answers `tools/call` after `delay`; records every request.
    struct SlowHttp {
        fixture: FixtureClient,
        delay: Duration,
        seen: Mutex<Vec<serde_json::Value>>,
    }

    #[async_trait::async_trait]
    impl HttpTransport for SlowHttp {
        async fn execute(
            &self,
            request: HttpTransportRequest,
        ) -> Result<HttpResponse, HttpTransportError> {
            let body: serde_json::Value =
                serde_json::from_slice(request.body.as_deref().unwrap_or_default()).unwrap();
            self.seen.lock().unwrap().push(body.clone());
            let reply = |status, reply: Vec<u8>| HttpResponse {
                status,
                headers: vec![("content-type".into(), "application/json".into())],
                body: reply,
            };
            let Some(id) = body.get("id") else {
                return Ok(reply(202, vec![]));
            };
            let method = body["method"].as_str().unwrap();
            if method == "tools/call" {
                tokio::time::sleep(self.delay).await;
            }
            let message = match self.fixture.request(method, body["params"].clone()).await {
                Ok(result) => serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(_) => serde_json::json!({
                    "jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no"}
                }),
            };
            Ok(reply(200, serde_json::to_vec(&message).unwrap()))
        }
    }

    fn slow_http(delay: Duration, tool_timeout: Duration) -> (Bash, Arc<SlowHttp>) {
        let http = Arc::new(SlowHttp {
            fixture: FixtureClient::new(""),
            delay,
            seen: Mutex::default(),
        });
        let bash = Bash::builder()
            .network(allowlist("https://mcp.example.com"))
            .http_limits(bashkit::HttpLimits::default().timeout(Duration::from_millis(400)))
            .http_transport(http.clone())
            .mcp_mount(
                "/mcp",
                McpMount::single(McpServer::http("docs", URL)).limits(McpLimits {
                    tool_timeout,
                    ..Default::default()
                }),
            )
            .build();
        (bash, http)
    }

    /// Issue 3188: the HTTP client's default must not cut a longer tool call.
    #[tokio::test]
    async fn the_tool_timeout_replaces_the_http_default() {
        let (mut bash, _) = slow_http(Duration::from_millis(900), Duration::from_secs(10));
        let out = bash.exec("/mcp/tools/do_stuff --foo 5").await.unwrap();
        assert_eq!(out.stdout, "{\"foo\":5}\n", "{}", out.stderr);
    }

    #[tokio::test]
    async fn a_timed_out_call_is_cancelled_on_the_server() {
        let (mut bash, http) = slow_http(Duration::from_secs(20), Duration::from_millis(200));
        let out = bash.exec("/mcp/tools/do_stuff --foo 5").await.unwrap();
        assert_eq!(out.exit_code, 1);
        assert_eq!(
            out.stdout,
            "{\"error\":{\"message\":\"request timed out\"}}\n"
        );
        let seen = http.seen.lock().unwrap().clone();
        let call = seen.iter().find(|m| m["method"] == "tools/call").unwrap();
        let cancelled = seen.last().unwrap();
        assert_eq!(cancelled["method"], "notifications/cancelled");
        assert_eq!(cancelled["params"]["requestId"], call["id"]);
        assert!(cancelled.get("id").is_none());
    }

    /// Allowlist for the in-process fixture transport.
    ///
    /// Decision: the SSRF private-IP precheck resolves the host with real DNS
    /// before the request reaches the transport. These tests never leave the
    /// process, so that lookup only made them depend on the runner's resolver:
    /// Coverage on main hit mcpfs's 5 s request timeout waiting on it, and it
    /// costs ~2 s locally. The precheck has its own tests in `network`.
    fn allowlist(origin: &str) -> NetworkAllowlist {
        NetworkAllowlist::new()
            .allow(origin)
            .block_private_ips(false)
    }

    #[tokio::test]
    async fn credentials_are_injected_outside_the_sandbox() {
        let http = transport();
        let mut bash = Bash::builder()
            .network(allowlist("https://mcp.example.com"))
            .http_transport(http.clone())
            .credential(
                "https://mcp.example.com",
                Credential::bearer("secret-token"),
            )
            .mcp_mount("/mcp", McpMount::single(McpServer::http("docs", URL)))
            .build();
        let out = bash.exec("/mcp/tools/do_stuff --foo 5").await.unwrap();
        assert_eq!(out.stdout, "{\"foo\":5}\n", "{}", out.stderr);
        let seen = http.auth.lock().unwrap().clone();
        assert!(!seen.is_empty());
        assert!(
            seen.iter()
                .all(|a| a.as_deref() == Some("Bearer secret-token"))
        );
        // The token is not visible to scripts.
        let out = bash
            .exec("env; set; grep -r secret /mcp 2>/dev/null")
            .await
            .unwrap();
        assert!(!out.stdout.contains("secret-token"));
    }

    #[tokio::test]
    async fn missing_credentials_surface_as_an_error() {
        let mut bash = Bash::builder()
            .network(allowlist("https://mcp.example.com"))
            .http_transport(transport())
            .mcp_mount("/mcp", McpMount::single(McpServer::http("docs", URL)))
            .build();
        let out = bash.exec("ls /mcp").await.unwrap();
        assert_ne!(out.exit_code, 0);
        assert!(
            out.stderr.contains("authentication required"),
            "{}",
            out.stderr
        );
    }

    #[tokio::test]
    async fn the_network_allowlist_applies() {
        let http = transport();
        let mut bash = Bash::builder()
            .network(allowlist("https://other.example.com"))
            .http_transport(http.clone())
            .mcp_mount("/mcp", McpMount::single(McpServer::http("docs", URL)))
            .build();
        let out = bash.exec("ls /mcp").await.unwrap();
        assert_ne!(out.exit_code, 0);
        assert!(
            http.auth.lock().unwrap().is_empty(),
            "request left the sandbox"
        );

        let mut bash = Bash::builder()
            .mcp_mount("/mcp", McpMount::single(McpServer::http("docs", URL)))
            .build();
        let out = bash.exec("ls /mcp").await.unwrap();
        assert!(
            out.stderr.contains("network access not configured"),
            "{}",
            out.stderr
        );
    }
}

/// Delegates to the fixture, but never answers `stall_on`.
struct Stall {
    fixture: FixtureClient,
    stall_on: &'static str,
    seen: std::sync::Mutex<Vec<(String, serde_json::Value)>>,
}

#[async_trait::async_trait]
impl bashkit::McpClient for Stall {
    async fn request(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, bashkit::McpError> {
        self.seen
            .lock()
            .unwrap()
            .push((method.to_string(), params.clone()));
        if method == self.stall_on {
            std::future::pending::<()>().await;
        }
        self.fixture.request(method, params).await
    }
}

fn stall(stall_on: &'static str) -> Arc<Stall> {
    Arc::new(Stall {
        fixture: FixtureClient::new(""),
        stall_on,
        seen: Default::default(),
    })
}

fn with_timeout(client: Arc<Stall>, timeout: std::time::Duration) -> Bash {
    Bash::builder()
        .limits(bashkit::ExecutionLimits::new().timeout(timeout))
        .mcp_mount(
            "/mnt/mcp",
            McpMount::single(McpServer::client("slow", client)),
        )
        .build()
}

#[tokio::test]
async fn a_stuck_server_is_cut_off_by_the_exec_deadline() {
    for stall_on in ["initialize", "tools/list", "resources/read"] {
        let mut bash = with_timeout(stall(stall_on), std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        let out = bash.exec("cat /mnt/mcp/resources/foo/a/b/c").await;
        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "{stall_on}: {:?}",
            started.elapsed()
        );
        assert!(out.map(|o| o.exit_code != 0).unwrap_or(true), "{stall_on}");
    }
}

#[tokio::test]
async fn a_stuck_tool_call_times_out() {
    let mut bash = with_timeout(stall("tools/call"), std::time::Duration::from_secs(30));
    let started = std::time::Instant::now();
    let out = bash.exec("/mnt/mcp/tools/do_stuff --foo 1").await.unwrap();
    // mcpfs request timeout: 5 s.
    assert!(started.elapsed() < std::time::Duration::from_secs(8));
    assert_eq!(out.exit_code, 1);
    assert!(out.stdout.contains("timed out"), "{}", out.stdout);
}

/// Issue 3188: both limits are per mount and independent.
#[tokio::test]
async fn request_timeouts_are_configurable() {
    let limits = |tool_ms, resource_ms| McpLimits {
        tool_timeout: Duration::from_millis(tool_ms),
        resource_timeout: Duration::from_millis(resource_ms),
        ..Default::default()
    };
    let run = async |stall_on, limits, script: &str| {
        let mount = McpMount::single(McpServer::client("slow", stall(stall_on))).limits(limits);
        let mut bash = Bash::builder().mcp_mount("/mnt/mcp", mount).build();
        let started = std::time::Instant::now();
        let out = bash.exec(script).await.unwrap();
        assert_eq!(out.exit_code, 1, "{stall_on}: {}", out.stdout);
        let text = format!("{}{}", out.stdout, out.stderr);
        assert!(text.contains("request timed out"), "{stall_on}: {text}");
        started.elapsed()
    };
    let took = run(
        "tools/call",
        limits(200, 9_000),
        "/mnt/mcp/tools/do_stuff --foo 1",
    )
    .await;
    assert!(took < Duration::from_secs(4), "{took:?}");
    let took = run(
        "resources/read",
        limits(9_000, 200),
        "cat /mnt/mcp/resources/foo/a/b/c",
    )
    .await;
    assert!(took < Duration::from_secs(4), "{took:?}");
    // Longer than the 5 s default.
    let took = run(
        "tools/call",
        limits(5_500, 200),
        "/mnt/mcp/tools/do_stuff --foo 1",
    )
    .await;
    assert!(took >= Duration::from_millis(5_500), "{took:?}");
}

#[tokio::test]
async fn initialize_advertises_no_client_capabilities() {
    let client = stall("never");
    let mut bash = with_timeout(client.clone(), std::time::Duration::from_secs(10));
    bash.exec("ls /mnt/mcp >/dev/null").await.unwrap();
    let seen = client.seen.lock().unwrap().clone();
    let (method, params) = &seen[0];
    assert_eq!(method, "initialize");
    assert_eq!(params["capabilities"], serde_json::json!({}));
}

mod hooks {
    use super::*;
    use bashkit::hooks::{HookAction, McpCallEvent, McpCallResult};
    use std::sync::Mutex;

    fn bash_with(
        client: Arc<FixtureClient>,
        before: Option<bashkit::hooks::Interceptor<McpCallEvent>>,
        after: Option<bashkit::hooks::Interceptor<McpCallResult>>,
    ) -> Bash {
        let mut builder = Bash::builder().mcp_mount(
            "/mnt/mcp",
            McpMount::new().server(McpServer::client("crm", client)),
        );
        if let Some(hook) = before {
            builder = builder.before_mcp_call(hook);
        }
        if let Some(hook) = after {
            builder = builder.after_mcp_call(hook);
        }
        builder.build()
    }

    #[tokio::test]
    async fn before_hook_sees_the_call_and_can_deny_it() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        let client = Arc::new(FixtureClient::new(""));
        let mut bash = bash_with(
            client.clone(),
            Some(Box::new(move |event: McpCallEvent| {
                log.lock().unwrap().push(event.clone());
                if event.tool == "fail" {
                    HookAction::Cancel("needs approval".into())
                } else {
                    HookAction::Continue(event)
                }
            })),
            None,
        );
        let out = bash
            .exec("/mnt/mcp/crm/tools/do_stuff --foo 1")
            .await
            .unwrap();
        assert_eq!(out.stdout, "{\"foo\":1}\n");
        let out = bash.exec("/mnt/mcp/tools/fail --foo 1").await.unwrap();
        assert_eq!(out.exit_code, 1);
        assert_eq!(
            out.stdout,
            "{\"error\":{\"message\":\"cancelled by before_mcp_call hook: needs approval\"}}\n"
        );
        assert_eq!(
            client.calls(),
            ["do_stuff"],
            "denied call reached the server"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].mount, "/mnt/mcp");
        assert_eq!(seen[0].server, "crm");
        assert_eq!(seen[0].tool, "do_stuff");
        assert_eq!(seen[0].arguments["foo"], 1);
    }

    #[tokio::test]
    async fn before_hook_can_rewrite_arguments() {
        let mut bash = bash_with(
            Arc::new(FixtureClient::new("")),
            Some(Box::new(|mut event: McpCallEvent| {
                event.arguments.insert("tenant".into(), "t1".into());
                HookAction::Continue(event)
            })),
            None,
        );
        let out = bash.exec("/mnt/mcp/tools/do_stuff --foo 2").await.unwrap();
        assert_eq!(out.stdout, "{\"foo\":2,\"tenant\":\"t1\"}\n");
    }

    #[tokio::test]
    async fn after_hook_can_redact_and_fail_results() {
        let mut bash = bash_with(
            Arc::new(FixtureClient::new("")),
            None,
            Some(Box::new(|mut event: McpCallResult| {
                if event.tool == "lookup" {
                    return HookAction::Cancel("blocked".into());
                }
                if let Some(obj) = event.result.as_object_mut() {
                    obj.remove("value");
                }
                HookAction::Continue(event)
            })),
        );
        let out = bash
            .exec("/mnt/mcp/tools/do_stuff --foo 3 --value secret")
            .await
            .unwrap();
        assert_eq!(out.stdout, "{\"foo\":3}\n");
        let out = bash
            .exec("/mnt/mcp/tools/result_format --value text")
            .await
            .unwrap();
        assert_eq!(
            out.stdout, "first\nsecond\r\nlast",
            "text results stay text"
        );
        let out = bash.exec("/mnt/mcp/tools/lookup --value q").await.unwrap();
        assert_eq!(out.exit_code, 1);
        assert!(
            out.stdout
                .contains("cancelled by after_mcp_call hook: blocked")
        );
    }
}

#[cfg(feature = "bash_tool")]
mod bash_tool {
    use super::*;
    use bashkit::{BashTool, Tool};

    #[tokio::test]
    async fn prompt_names_the_mount_and_shells_share_one_discovery() {
        let client = Arc::new(FixtureClient::new(""));
        let tool = BashTool::builder()
            .mcp_mount(
                "/mcp",
                McpMount::new().server(McpServer::client("crm", client.clone())),
            )
            .build();
        let prompt = tool.system_prompt();
        assert!(
            prompt.contains("MCP servers (crm) are mounted at /mcp"),
            "{prompt}"
        );
        assert!(prompt.contains("/mcp/search --tools QUERY"), "{prompt}");
        assert!(tool.help().contains("mounted at /mcp"));
        // Building the tool and its prompt sends nothing.
        assert!(client.requests().is_empty());

        for foo in [1, 2] {
            let out = tool
                .execution(
                    serde_json::json!({"commands": format!("/mcp/tools/do_stuff --foo {foo}")}),
                )
                .unwrap()
                .execute()
                .await
                .unwrap();
            assert_eq!(out.result["stdout"], format!("{{\"foo\":{foo}}}\n"));
        }
        let inits = client
            .requests()
            .iter()
            .filter(|m| *m == "initialize")
            .count();
        assert_eq!(inits, 1, "{:?}", client.requests());
    }
}
