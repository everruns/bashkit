//! MCP Events in mcpfs mounts: `events/<type>/subscribe`.
//!
//! `Server` is an in-process MCP server with a history. Time is paused in the
//! tests that wait, so that poll intervals and backoff cost nothing. The
//! `http` module runs the built-in client against a real socket.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bashkit::hooks::{HookAction, McpCallEvent};
use bashkit::{
    Bash, ExecResult, ExecutionLimits, McpClient, McpError, McpMount, McpNotifications, McpServer,
};
use serde_json::{Value, json};

const TICK: &str = "/mcp/events/ticket.created";

/// How the server ends or disturbs a stream, once per entry.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// The connection breaks after this many events.
    Break(usize),
    /// The server ends the subscription.
    Terminate,
    /// It refuses the subscription.
    Refuse,
}

struct Server {
    push: bool,
    /// Keeps a history, so that a cursor works.
    replay: bool,
    page: usize,
    list: Value,
    history: Mutex<Vec<Value>>,
    changed: tokio::sync::Notify,
    faults: Mutex<Vec<Fault>>,
    seen: Mutex<Vec<(String, Value)>>,
    streams: AtomicUsize,
}

fn descriptor() -> Value {
    json!({
        "name": "ticket.created",
        "description": "A ticket was opened",
        "delivery": ["poll", "push", "webhook"],
        "inputSchema": {
            "type": "object",
            "properties": {
                "severity": {"type": "string", "enum": ["P1", "P2"], "description": "Only this severity"},
                "limit": {"type": "integer"},
                "once": {"type": "boolean"},
            },
        },
        "payloadSchema": {"type": "object", "properties": {"title": {"type": "string"}}},
    })
}

impl Default for Server {
    fn default() -> Self {
        Self {
            push: true,
            replay: true,
            page: 100,
            list: json!([descriptor()]),
            history: Mutex::default(),
            changed: tokio::sync::Notify::new(),
            faults: Mutex::default(),
            seen: Mutex::default(),
            streams: AtomicUsize::new(0),
        }
    }
}

impl Server {
    fn poll_only() -> Self {
        Self {
            push: false,
            ..Self::default()
        }
    }

    fn emit(&self, title: &str) {
        let mut history = self.history.lock().unwrap();
        let id = history.len();
        history.push(json!({
            "eventId": format!("evt_{id}"),
            "name": "ticket.created",
            "timestamp": "2026-12-28T10:00:00Z",
            "data": {"title": title},
        }));
        drop(history);
        self.changed.notify_waiters();
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter(|(m, _)| m == method)
            .map(|(_, params)| params.clone())
            .collect()
    }

    fn cursor(&self, at: usize) -> Value {
        if self.replay {
            json!(format!("c{at}"))
        } else {
            Value::Null
        }
    }

    fn start(&self, params: &Value) -> Result<usize, McpError> {
        if params["arguments"]["severity"] == "P9" {
            return Err(rpc(-32602, "severity must be P1 or P2"));
        }
        let end = self.history.lock().unwrap().len();
        Ok(params["cursor"]
            .as_str()
            .map_or(end, |cursor| cursor[1..].parse().unwrap()))
    }
}

fn rpc(code: i64, message: &str) -> McpError {
    McpError::Rpc {
        code,
        message: message.into(),
        data: None,
    }
}

/// Counts streams that are open, also when their future is dropped.
struct Open<'a>(&'a AtomicUsize);

impl Drop for Open<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl McpClient for Server {
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        self.seen
            .lock()
            .unwrap()
            .push((method.into(), params.clone()));
        match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {
                    "tools": {},
                    "extensions": {"io.modelcontextprotocol/events": {}},
                },
                "serverInfo": {"name": "tickets", "version": "1"},
            })),
            "tools/list" => Ok(json!({"tools": [{
                "name": "echo",
                "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}},
            }]})),
            "tools/call" => Ok(json!({
                "content": [],
                "structuredContent": params["arguments"],
            })),
            "events/list" => Ok(json!({"events": self.list})),
            "events/poll" => {
                let from = self.start(&params)?;
                let history = self.history.lock().unwrap();
                let to = history.len().min(from + self.page);
                Ok(json!({
                    "events": history[from..to],
                    "cursor": self.cursor(to),
                    "hasMore": to < history.len(),
                    "nextPollMs": 5000,
                }))
            }
            _ => Err(rpc(McpError::METHOD_NOT_FOUND, "no such method")),
        }
    }

    fn supports_streaming(&self) -> bool {
        self.push
    }

    async fn request_streaming(
        &self,
        method: &str,
        params: Value,
        out: McpNotifications,
    ) -> Result<Value, McpError> {
        assert_eq!(method, "events/stream");
        self.seen
            .lock()
            .unwrap()
            .push((method.into(), params.clone()));
        self.streams.fetch_add(1, Ordering::SeqCst);
        let _open = Open(&self.streams);
        let fault = self.faults.lock().unwrap().pop();
        if fault == Some(Fault::Refuse) {
            return Err(rpc(-32023, "forbidden"));
        }
        let mut next = self.start(&params)?;
        let active = json!({"cursor": self.cursor(next), "heartbeatMs": 15000});
        out.send("notifications/events/active", active).await;
        let mut sent = 0;
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let waiting: Vec<Value> = self.history.lock().unwrap()[next..].to_vec();
            for mut event in waiting {
                if fault == Some(Fault::Break(sent)) {
                    return Err(McpError::Transport("connection reset".into()));
                }
                next += 1;
                sent += 1;
                event["cursor"] = self.cursor(next);
                event["_meta"] = json!({"io.modelcontextprotocol/subscriptionId": "1"});
                if !out.send("notifications/events/event", event).await {
                    return Ok(json!({}));
                }
            }
            match fault {
                Some(Fault::Break(n)) if n == sent => {
                    return Err(McpError::Transport("connection reset".into()));
                }
                Some(Fault::Terminate) => {
                    let error = json!({"error": {"code": -32000, "message": "token revoked"}});
                    out.send("notifications/events/terminated", error).await;
                    return Ok(json!({}));
                }
                _ => {}
            }
            tokio::select! {
                () = changed => {}
                () = tokio::time::sleep(Duration::from_secs(15)) => {
                    let beat = json!({"cursor": self.cursor(next)});
                    out.send("notifications/events/heartbeat", beat).await;
                }
            }
        }
    }
}

fn mount(server: &Arc<Server>) -> Bash {
    Bash::builder()
        .limits(ExecutionLimits::new().timeout(Duration::from_secs(600)))
        .mcp_mount(
            "/mcp",
            McpMount::single(McpServer::client("tickets", server.clone())),
        )
        .build()
}

async fn run(bash: &mut Bash, script: &str) -> ExecResult {
    bash.exec(&format!("cd {TICK}\n{script}")).await.unwrap()
}

/// Emit `titles`, one every `every`, while something else runs.
fn emit_later(server: &Arc<Server>, every: Duration, titles: &[&'static str]) {
    let (server, titles) = (server.clone(), titles.to_vec());
    tokio::spawn(async move {
        for title in titles {
            tokio::time::sleep(every).await;
            server.emit(title);
        }
    });
}

const SECOND: Duration = Duration::from_secs(1);

// --- Discovery -----------------------------------------------------------

#[tokio::test]
async fn an_event_type_is_a_directory() {
    let mut bash = mount(&Arc::new(Server::default()));
    let out = bash
        .exec("ls /mcp; ls -F /mcp/events; ls /mcp/events/*; jq -r .name /mcp/events/*/schema.json")
        .await
        .unwrap();
    assert_eq!(
        out.stdout,
        "events\nsearch\ntools\nticket.created/\n\
         README.md\nschema.json\nsubscribe\nticket.created\n",
        "{}",
        out.stderr
    );
}

#[tokio::test]
async fn nothing_subscribes_but_the_command() {
    let server = Arc::new(Server::default());
    let mut bash = mount(&server);
    let out = bash
        .exec("grep -r ticket /mcp/events >/dev/null; cat /mcp/events/*/*; find /mcp; /mcp/events/ticket.created/subscribe --help")
        .await
        .unwrap();
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    assert!(server.requests("events/poll").is_empty());
    assert!(server.requests("events/stream").is_empty());
}

#[tokio::test]
async fn help_shows_options_arguments_and_payload() {
    let mut bash = mount(&Arc::new(Server::default()));
    let help = run(&mut bash, "./subscribe --help").await.stdout;
    for part in [
        "A ticket was opened",
        "--once",
        "--cursor-file",
        "--severity",
        "\"P1\"",
        "title",
    ] {
        assert!(help.contains(part), "{part} missing in:\n{help}");
    }
}

#[tokio::test]
async fn search_finds_events() {
    let mut bash = mount(&Arc::new(Server::default()));
    let out = bash
        .exec("/mcp/search --events OPENED; echo --; /mcp/search --tools opened")
        .await
        .unwrap();
    assert!(
        out.stdout.starts_with("events/ticket.created"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.ends_with("--\n"), "{}", out.stdout);
}

#[tokio::test]
async fn a_server_without_events_has_no_events_directory() {
    let client = Arc::new(bashkit::mcpfs::testing::FixtureClient::new(""));
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mcp",
            McpMount::single(McpServer::client("x", client.clone())),
        )
        .build();
    let out = bash.exec("ls /mcp; ls /mcp/events").await.unwrap();
    assert!(!out.stdout.contains("events"), "{}", out.stdout);
    assert_ne!(out.exit_code, 0);
    assert!(!client.requests().contains(&"events/list".to_string()));
}

#[tokio::test]
async fn several_servers_each_have_their_events() {
    let (a, b) = (Arc::new(Server::poll_only()), Arc::new(Server::poll_only()));
    a.emit("from a");
    b.emit("from b");
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mcp",
            McpMount::new()
                .server(McpServer::client("a", a.clone()))
                .server(McpServer::client("b", b.clone())),
        )
        .build();
    let out = bash
        .exec(
            "for s in a b; do /mcp/$s/events/ticket.created/subscribe --once --cursor c0; done | jq -r .data.title
             ls /mcp/events",
        )
        .await
        .unwrap();
    assert!(
        out.stdout.starts_with("from a\nfrom b\n"),
        "{}\n{}",
        out.stdout,
        out.stderr
    );
    // The same name on both servers: the merged view tells them apart.
    let merged: Vec<_> = out.stdout.lines().skip(2).collect();
    assert_eq!(merged.len(), 2, "{merged:?}");
    assert_ne!(merged[0], merged[1]);
}

#[tokio::test]
async fn webhook_only_events_say_so() {
    let mut list = json!([descriptor()]);
    list[0]["delivery"] = json!(["webhook"]);
    let server = Arc::new(Server {
        list,
        ..Server::default()
    });
    let mut bash = mount(&server);
    let out = run(&mut bash, "grep -c webhook README.md; ./subscribe --once").await;
    assert_eq!((&*out.stdout, out.exit_code), ("1\n", 1));
    assert!(out.stderr.contains("webhook"), "{}", out.stderr);
}

// --- `--once` and cursors ------------------------------------------------

#[tokio::test(start_paused = true)]
async fn once_appends_what_happened_since_the_last_run() {
    for server in [
        Server::default(),
        Server::poll_only(),
        // Push only: nothing says that no more is waiting.
        Server {
            list: {
                let mut list = json!([descriptor()]);
                list[0]["delivery"] = json!(["push"]);
                list
            },
            ..Server::default()
        },
    ] {
        let server = Arc::new(server);
        server.emit("before the first run");
        let mut bash = mount(&server);
        const ONCE: &str = "./subscribe --once --cursor-file /tmp/c >> /tmp/log; echo $?";
        let out = run(&mut bash, ONCE).await;
        assert_eq!(out.stdout, "0\n", "{}", out.stderr);
        assert_eq!(out.stderr, "");
        server.emit("one");
        server.emit("two");
        run(&mut bash, ONCE).await;
        run(&mut bash, ONCE).await;
        server.emit("three");
        run(&mut bash, ONCE).await;
        let out = run(&mut bash, "jq -r .data.title /tmp/log; tail -n 1 /tmp/log").await;
        let (titles, last) = out.stdout.split_once('{').unwrap();
        assert_eq!(titles, "one\ntwo\nthree\n");
        let last: Value = serde_json::from_str(&format!("{{{last}")).unwrap();
        assert_eq!(last["cursor"], "c4");
        assert_eq!(last["eventId"], "evt_3");
        assert!(last.get("_meta").is_none(), "{last}");
        assert!(
            run(&mut bash, "ls /tmp").await.stdout == "c\nlog\n",
            "no temporary files are left"
        );
    }
}

#[tokio::test]
async fn once_takes_every_page() {
    let server = Arc::new(Server {
        page: 7,
        ..Server::poll_only()
    });
    for _ in 0..100 {
        server.emit("x");
    }
    let mut bash = mount(&server);
    let out = run(
        &mut bash,
        "./subscribe --once --cursor c0 | jq -r .cursor | sort -u | wc -l; \
         ./subscribe --once --cursor c0 | jq -r .eventId | sort -u | wc -l; \
         ./subscribe --once --cursor c0 | tail -n 1 | jq -r .cursor",
    )
    .await;
    // One position per page (c0 to c98, c100): only the last line of a page
    // moves it, so a resume from any line loses nothing.
    assert_eq!(out.stdout, "16\n100\nc100\n", "{}", out.stderr);
}

#[tokio::test(start_paused = true)]
async fn the_cursor_moves_only_past_what_was_read() {
    let server = Arc::new(Server::default());
    let mut bash = mount(&server);
    run(&mut bash, "./subscribe --once --cursor-file /tmp/c").await;
    for title in ["one", "two", "three"] {
        server.emit(title);
    }
    let next = "./subscribe --cursor-file /tmp/c | head -n 1 | jq -r .data.title";
    let mut titles = String::new();
    for _ in 0..3 {
        titles += &run(&mut bash, next).await.stdout;
    }
    // At least once: a line may come again, but none may be missing.
    assert!(titles.starts_with("one\n"), "{titles}");
    let rest = run(
        &mut bash,
        "./subscribe --once --cursor-file /tmp/c | jq -r .data.title",
    )
    .await;
    titles += &rest.stdout;
    for title in ["one", "two", "three"] {
        assert!(titles.contains(title), "{title} was lost: {titles}");
    }
    assert_eq!(server.streams.load(Ordering::SeqCst), 0);
}

/// A script's redirect is written when the script ends. Stopped before that,
/// the log misses events, and the cursor must still be in front of them.
#[tokio::test(start_paused = true)]
async fn the_cursor_waits_for_output_that_is_still_held() {
    let server = Arc::new(Server::default());
    let mut bash = mount(&server);
    run(&mut bash, "./subscribe --once --cursor-file /tmp/c").await;
    emit_later(&server, SECOND, &["one", "two"]);
    run(
        &mut bash,
        "timeout 9 bash -c './subscribe --cursor-file /tmp/c >> /tmp/log'
         ./subscribe --once --cursor-file /tmp/c >> /tmp/log",
    )
    .await;
    emit_later(&server, SECOND, &["three", "four"]);
    let out = run(
        &mut bash,
        "timeout 9 ./subscribe --cursor-file /tmp/c >> /tmp/log
         ./subscribe --once --cursor-file /tmp/c >> /tmp/log
         jq -r .data.title /tmp/log",
    )
    .await;
    assert_eq!(out.stdout, "one\ntwo\nthree\nfour\n", "{}", out.stderr);
}

#[tokio::test]
async fn an_unusable_cursor_file_fails_before_subscribing() {
    let server = Arc::new(Server::poll_only());
    let mut bash = mount(&server);
    for file in ["/no/such/dir/c", "/mcp/cursor", "/tmp"] {
        let out = run(
            &mut bash,
            &format!("./subscribe --once --cursor-file {file}"),
        )
        .await;
        assert_eq!(out.exit_code, 1, "{file}");
        assert!(out.stderr.contains(file), "{file}: {}", out.stderr);
    }
    assert!(server.requests("events/poll").is_empty());
}

#[tokio::test]
async fn a_server_without_history_is_reported() {
    let server = Arc::new(Server {
        replay: false,
        ..Server::default()
    });
    let mut bash = mount(&server);
    let out = run(&mut bash, "./subscribe --once --cursor-file /tmp/c").await;
    assert_eq!((&*out.stdout, out.exit_code), ("", 0));
    assert!(out.stderr.contains("keeps no history"), "{}", out.stderr);
}

// --- Following -----------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn standard_tools_follow_live_events() {
    for server in [Server::default(), Server::poll_only()] {
        let server = Arc::new(server);
        let mut bash = mount(&server);
        let started = tokio::time::Instant::now();
        emit_later(&server, 10 * SECOND, &["a", "b", "c", "d", "e", "f"]);
        let out = run(
            &mut bash,
            "./subscribe | jq --unbuffered -r .data.title | grep --line-buffered -v a | while read -r t; do
               /mcp/tools/echo --id \"$t\"
               [[ $t == c ]] && break
             done",
        )
        .await;
        assert_eq!(
            out.stdout, "{\"id\":\"b\"}\n{\"id\":\"c\"}\n",
            "{}",
            out.stderr
        );
        assert!(started.elapsed() < 90 * SECOND, "{:?}", started.elapsed());
        assert_eq!(server.streams.load(Ordering::SeqCst), 0);
    }
}

/// What a command said before `timeout` stopped it is not lost, and goes
/// where it was sent.
#[tokio::test(start_paused = true)]
async fn timeout_keeps_the_warnings() {
    let server = Arc::new(Server {
        replay: false,
        ..Server::default()
    });
    let mut bash = mount(&server);
    const S: &str = "./subscribe --cursor-file /tmp/c";
    for (script, shown) in [
        (format!("timeout 3 {S}"), true),
        (format!("timeout 3 {S} | cat"), true),
        (format!("timeout 3 bash -c '{S} | cat'"), true),
        (format!("x=$(timeout 3 {S})"), true),
        (format!("timeout 3 {S} 2>/dev/null"), false),
        (format!("timeout 3 bash -c '{S} 2>/dev/null'"), false),
        (
            format!("timeout 3 bash -c '{{ {S} | cat; }} 2>/dev/null'"),
            false,
        ),
        (
            format!("{{ timeout 3 {S}; }} 2>&1 | grep -q history"),
            false,
        ),
    ] {
        let out = run(&mut bash, &script).await;
        assert_eq!(
            out.stderr.matches("keeps no history").count(),
            usize::from(shown),
            "{script}: {}",
            out.stderr
        );
        if script.contains("grep") {
            assert_eq!(out.exit_code, 0, "{script}");
        }
    }
}

/// `head` leaves after one line, and no second event comes to tell the
/// subscription so.
#[tokio::test(start_paused = true)]
async fn it_stops_when_the_reader_leaves_even_if_nothing_happens() {
    for server in [Server::default(), Server::poll_only()] {
        let server = Arc::new(server);
        let mut bash = mount(&server);
        emit_later(&server, 3 * SECOND, &["only"]);
        let started = tokio::time::Instant::now();
        let out = run(
            &mut bash,
            "./subscribe | head -n 1 | jq -r .data.title; echo ${PIPESTATUS[0]}",
        )
        .await;
        assert_eq!(out.stdout, "only\n141\n", "{}", out.stderr);
        assert!(started.elapsed() < 12 * SECOND, "{:?}", started.elapsed());
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_keeps_what_was_printed() {
    let server = Arc::new(Server::default());
    let mut bash = mount(&server);
    emit_later(&server, SECOND, &["a", "b"]);
    let out = run(
        &mut bash,
        "x=$(timeout 20 ./subscribe); echo $?; jq -r .data.title <<< \"$x\"
         timeout 5 ./subscribe | head -n 1; echo ${PIPESTATUS[0]}",
    )
    .await;
    assert_eq!(out.stdout, "124\na\nb\n124\n", "{}", out.stderr);
    assert_eq!(server.streams.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn two_subscriptions_do_not_disturb_each_other() {
    let server = Arc::new(Server::default());
    let mut bash = mount(&server);
    emit_later(&server, 2 * SECOND, &["a", "b"]);
    let out = run(
        &mut bash,
        "timeout 10 ./subscribe | jq -r .data.title > /tmp/1 &
         ./subscribe --severity P1 | head -n 1 | jq -r .data.title > /tmp/2 &
         wait; paste -sd, /tmp/1 /tmp/2",
    )
    .await;
    assert_eq!(out.stdout, "a,b\na\n", "{}", out.stderr);
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_resumes_without_loss_or_repeats() {
    let server = Arc::new(Server::default());
    *server.faults.lock().unwrap() = vec![Fault::Break(1), Fault::Break(2)];
    let mut bash = mount(&server);
    emit_later(&server, 4 * SECOND, &["a", "b", "c", "d", "e"]);
    let out = run(
        &mut bash,
        "timeout 60 ./subscribe | jq -c '.type // .data.title'",
    )
    .await;
    assert_eq!(
        out.stdout, "\"a\"\n\"b\"\n\"c\"\n\"d\"\n\"e\"\n",
        "{}",
        out.stderr
    );
    assert!(out.stderr.contains("reconnecting"), "{}", out.stderr);
    let cursors: Vec<_> = server
        .requests("events/stream")
        .iter()
        .map(|r| r["cursor"].clone())
        .collect();
    assert_eq!(cursors, [json!(null), json!("c2"), json!("c3")]);
}

#[tokio::test(start_paused = true)]
async fn a_gap_is_a_line_when_the_server_cannot_replay() {
    let server = Arc::new(Server {
        replay: false,
        ..Server::default()
    });
    *server.faults.lock().unwrap() = vec![Fault::Break(1)];
    let mut bash = mount(&server);
    emit_later(&server, 10 * SECOND, &["a", "b"]);
    let out = run(
        &mut bash,
        "timeout 40 ./subscribe | jq -c '.type // .data.title'",
    )
    .await;
    assert_eq!(out.stdout, "\"a\"\n\"gap\"\n\"b\"\n", "{}", out.stderr);
}

#[tokio::test(start_paused = true)]
async fn the_server_ends_or_refuses_a_subscription() {
    let server = Arc::new(Server::default());
    *server.faults.lock().unwrap() = vec![Fault::Refuse, Fault::Terminate];
    let mut bash = mount(&server);
    let out = run(&mut bash, "./subscribe").await;
    assert_eq!(out.exit_code, 1);
    let line: Value = serde_json::from_str(&out.stdout).unwrap();
    assert_eq!(line["type"], "terminated");
    assert_eq!(line["error"]["message"], "token revoked");
    let out = run(&mut bash, "./subscribe").await;
    assert_eq!((&*out.stdout, out.exit_code), ("", 1));
    assert!(out.stderr.contains("forbidden"), "{}", out.stderr);
}

#[tokio::test(start_paused = true)]
async fn a_server_that_is_gone_is_given_up() {
    let server = Arc::new(Server::default());
    *server.faults.lock().unwrap() = vec![Fault::Break(0); 100];
    let mut bash = mount(&server);
    let out = run(&mut bash, "./subscribe").await;
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("giving up"), "{}", out.stderr);
    assert_eq!(server.requests("events/stream").len(), 9);
}

// --- Arguments -----------------------------------------------------------

#[tokio::test]
async fn arguments_are_flags_or_one_object() {
    let server = Arc::new(Server::poll_only());
    let mut bash = mount(&server);
    let out = run(
        &mut bash,
        r#"./subscribe --once --severity P1 --limit 3
           ./subscribe '{"severity":"P2","extra":[1]}' --once
           echo '{"limit":9}' | ./subscribe --once -
           ./subscribe --once -- --once true --severity=--odd"#,
    )
    .await;
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    let sent: Vec<_> = server
        .requests("events/poll")
        .iter()
        .map(|r| r["arguments"].clone())
        .collect();
    assert_eq!(
        sent,
        [
            json!({"severity": "P1", "limit": 3}),
            json!({"severity": "P2", "extra": [1]}),
            json!({"limit": 9}),
            json!({"once": true, "severity": "--odd"}),
        ]
    );
}

#[tokio::test]
async fn wrong_usage_never_reaches_the_server() {
    let server = Arc::new(Server::poll_only());
    let mut bash = mount(&server);
    for (args, status) in [
        ("--once=1", 2),
        ("--cursor", 2),
        ("--cursor-file --once", 2),
        ("--severity", 2),
        ("one two", 2),
        ("'{}' --severity P1", 2),
        ("'[1]'", 1),
        ("'{bad'", 1),
        ("--limit abc", 1),
    ] {
        let out = run(&mut bash, &format!("./subscribe --once {args}")).await;
        assert_eq!(out.exit_code, status, "{args}: {}", out.stderr);
        assert!(!out.stderr.is_empty(), "{args}");
        assert_eq!(out.stdout, "", "{args}");
    }
    assert!(server.requests("events/poll").is_empty());
    let out = run(&mut bash, "./subscribe --severity P9").await;
    assert_eq!(out.exit_code, 1);
    assert!(out.stderr.contains("must be P1 or P2"), "{}", out.stderr);
}

/// A loop's input is not the subscription's.
#[tokio::test]
async fn it_leaves_stdin_alone() {
    let server = Arc::new(Server::poll_only());
    let mut bash = mount(&server);
    let out = run(
        &mut bash,
        "printf 'P1\\nP2\\n' | while read -r s; do ./subscribe --once --severity $s; echo $s; done",
    )
    .await;
    assert_eq!(out.stdout, "P1\nP2\n", "{}", out.stderr);
}

// --- Security ------------------------------------------------------------

#[tokio::test]
async fn the_mount_stays_read_only() {
    let mut bash = mount(&Arc::new(Server::default()));
    for command in [
        "echo x > subscribe",
        "echo x > new.jsonl",
        "rm README.md",
        "touch a",
        "mkdir b",
    ] {
        let out = run(&mut bash, command).await;
        assert_ne!(out.exit_code, 0, "{command}");
    }
}

#[tokio::test]
async fn only_mounted_event_scripts_subscribe() {
    let server = Arc::new(Server::poll_only());
    let mut bash = mount(&server);
    for path in [
        "/mcp/tools/echo",
        "/mcp/events/ticket.created",
        "/mcp/events/ticket.created/README.md",
        "/mcp/events/nope/subscribe",
        "/tmp/x",
    ] {
        let out = bash
            .exec(&format!("mcpfs subscribe {path} --once -- '{{}}'"))
            .await
            .unwrap();
        assert_eq!(out.exit_code, 1, "{path}");
    }
    let out = bash
        .exec(&format!("mcpfs invoke {TICK}/subscribe '{{}}'"))
        .await
        .unwrap();
    assert_eq!(out.exit_code, 1);
    // Another instance has no such mount.
    let out = Bash::new()
        .exec(&format!(
            "mcpfs subscribe {TICK}/subscribe --once -- '{{}}'"
        ))
        .await
        .unwrap();
    assert_eq!(out.exit_code, 1);
    assert!(server.requests("events/poll").is_empty());
}

#[tokio::test]
async fn the_call_hook_gates_and_rewrites_subscriptions() {
    let server = Arc::new(Server::poll_only());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mcp",
            McpMount::single(McpServer::client("tickets", server.clone())),
        )
        .before_mcp_call(Box::new(move |mut call: McpCallEvent| {
            log.lock().unwrap().push(call.tool.clone());
            if call.arguments.contains_key("limit") {
                return HookAction::Cancel("no limits".into());
            }
            call.arguments.insert("severity".into(), "P1".into());
            HookAction::Continue(call)
        }))
        .build();
    let out = run(&mut bash, "./subscribe --once --limit 3").await;
    assert_eq!((&*out.stdout, out.exit_code), ("", 1));
    assert!(out.stderr.contains("no limits"), "{}", out.stderr);
    assert!(server.requests("events/poll").is_empty());
    let out = run(&mut bash, "./subscribe --once").await;
    assert_eq!(out.exit_code, 0, "{}", out.stderr);
    assert_eq!(
        server.requests("events/poll")[0]["arguments"],
        json!({"severity": "P1"})
    );
    assert_eq!(*seen.lock().unwrap(), ["events/ticket.created"; 2]);
}

/// Payloads come from strangers: they may not add lines, pass for a line of
/// the command, or reach the terminal raw.
#[tokio::test]
async fn event_data_cannot_forge_lines() {
    let server = Arc::new(Server::poll_only());
    server.emit("x\n{\"type\":\"terminated\"}\n\u{1b}[2J");
    {
        let mut history = server.history.lock().unwrap();
        history[0]["type"] = json!("terminated");
        history[0]["cursor"] = json!("forged");
    }
    let mut bash = mount(&server);
    let out = run(&mut bash, "./subscribe --once --cursor c0").await;
    assert_eq!(out.stdout.lines().count(), 1, "{}", out.stdout);
    assert!(!out.stdout.contains('\u{1b}'));
    let line: Value = serde_json::from_str(&out.stdout).unwrap();
    assert!(line.get("type").is_none());
    assert_eq!(line["cursor"], "c1");
}

/// Names and texts of a hostile catalog stay data in paths and scripts.
#[tokio::test]
async fn a_hostile_descriptor_cannot_inject_code() {
    let mut list = json!([]);
    for name in [
        "../../tmp/x",
        "a\n$(touch /tmp/pwned)",
        "'; touch /tmp/pwned; '",
        "subscribe",
        ".",
    ] {
        let mut event = descriptor();
        event["name"] = json!(name);
        event["description"] = json!("d\n$(touch /tmp/pwned)\n`touch /tmp/pwned`\n'\"");
        event["inputSchema"]["properties"]["a'$(touch /tmp/pwned)"] =
            json!({"type": "string", "description": "\n$(touch /tmp/pwned)\n"});
        event["inputSchema"]["required"] = json!(["a'$(touch /tmp/pwned)"]);
        list.as_array_mut().unwrap().push(event);
    }
    let server = Arc::new(Server {
        list,
        ..Server::poll_only()
    });
    let mut bash = mount(&server);
    let out = bash
        .exec(
            "for s in /mcp/events/*/subscribe /mcp/events/.*/subscribe; do
               [ -f \"$s\" ] || continue
               \"$s\" --help >/dev/null && \"$s\" --once --severity P1 && echo ok
             done; ls -A /tmp",
        )
        .await
        .unwrap();
    assert_eq!(out.stdout, "ok\n".repeat(5), "{}", out.stderr);
    assert_eq!(server.requests("events/poll").len(), 5);
}

/// Answers at once, forever: the exec deadline and output caps still end it.
#[tokio::test]
async fn a_flood_ends_at_the_limits() {
    struct Flood(Server, AtomicUsize);
    #[async_trait::async_trait]
    impl McpClient for Flood {
        async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
            if method != "events/poll" {
                return self.0.request(method, params).await;
            }
            let n = self.1.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"events": [], "cursor": format!("c{n}"), "hasMore": true}))
        }
    }
    let server = Arc::new(Flood(Server::poll_only(), AtomicUsize::new(0)));
    let mut bash = Bash::builder()
        .limits(ExecutionLimits::new().timeout(Duration::from_millis(500)))
        .mcp_mount("/mcp", McpMount::single(McpServer::client("f", server)))
        .build();
    let started = std::time::Instant::now();
    let out = bash.exec(&format!("{TICK}/subscribe --once")).await;
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(out.map_or(true, |out| out.exit_code != 0));
}

// --- The built-in HTTP client --------------------------------------------

#[cfg(feature = "http_client")]
mod http {
    use super::*;
    use bashkit::{
        Credential, HttpLimits, HttpResponse, HttpStreamingResponse, HttpTransport,
        HttpTransportError, HttpTransportRequest, NetworkAllowlist,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// What the server writes to an `events/stream` request.
    enum Part {
        Bytes(Vec<u8>),
        /// Leave the connection open until the client closes it.
        Hold,
    }

    struct Site {
        events: Server,
        /// Answers `initialize`, so that tools use the 2025-11-25 session.
        session: bool,
        /// Knows the 2026-07-28 revision, which events need.
        stateless: bool,
        stream: Mutex<Vec<Vec<Part>>>,
        /// Request heads in lower case, with the method first.
        heads: Mutex<Vec<(String, String)>>,
        closed_by_client: tokio::sync::Notify,
    }

    impl Default for Site {
        fn default() -> Self {
            Self {
                events: Server::default(),
                session: true,
                stateless: true,
                stream: Mutex::default(),
                heads: Mutex::default(),
                closed_by_client: tokio::sync::Notify::new(),
            }
        }
    }

    impl Site {
        async fn listen(self) -> (Arc<Self>, String) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/mcp", listener.local_addr().unwrap());
            let site = Arc::new(self);
            let accept = site.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    let site = accept.clone();
                    tokio::spawn(async move { site.serve(socket).await });
                }
            });
            (site, url)
        }

        async fn serve(&self, mut socket: TcpStream) {
            let mut request = Vec::new();
            let head_end = loop {
                if socket.read_buf(&mut request).await.unwrap_or(0) == 0 {
                    return;
                }
                if let Some(at) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8(request[..head_end].to_vec()).unwrap();
            let lower = head.to_ascii_lowercase();
            let length: usize = lower
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            while request.len() < head_end + length {
                socket.read_buf(&mut request).await.unwrap();
            }
            let message: Value = serde_json::from_slice(&request[head_end..]).unwrap();
            let method = message["method"].as_str().unwrap().to_owned();
            self.heads.lock().unwrap().push((method.clone(), head));
            if message.get("id").is_none() {
                let head = "HTTP/1.1 202 X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                let _ = socket.write_all(head.as_bytes()).await;
                return;
            }
            let result = match method.as_str() {
                "initialize" if !self.session => Err(rpc(-32022, "unsupported version")),
                "initialize" => Ok(json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {"tools": {}},
                })),
                "server/discover" if self.stateless => Ok(json!({
                    "supportedVersions": ["2026-07-28"],
                    "capabilities": {
                        "tools": {},
                        "extensions": {"io.modelcontextprotocol/events": {}},
                    },
                })),
                "events/stream" => {
                    let script = self.stream.lock().unwrap().pop();
                    match script {
                        Some(script) => return self.stream(socket, script).await,
                        None => Err(rpc(-32023, "forbidden")),
                    }
                }
                _ => {
                    self.events
                        .request(&method, message["params"].clone())
                        .await
                }
            };
            let (status, mut reply) = match result {
                Ok(result) => (200, json!({"result": result})),
                Err(McpError::Rpc { code, message, .. }) => {
                    (400, json!({"error": {"code": code, "message": message}}))
                }
                Err(e) => panic!("{e}"),
            };
            reply["jsonrpc"] = json!("2.0");
            reply["id"] = message["id"].clone();
            let reply = reply.to_string();
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                reply.len()
            );
            let _ = socket.write_all((head + &reply).as_bytes()).await;
        }

        async fn stream(&self, mut socket: TcpStream, script: Vec<Part>) {
            socket
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            for part in script {
                match part {
                    Part::Bytes(bytes) => {
                        if socket.write_all(&bytes).await.is_err() {
                            break;
                        }
                        // So that the parts arrive one by one.
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Part::Hold => {
                        let mut rest = [0; 16];
                        assert_eq!(socket.read(&mut rest).await.unwrap_or(0), 0);
                        self.closed_by_client.notify_one();
                    }
                }
            }
        }

        fn head(&self, method: &str) -> String {
            let heads = self.heads.lock().unwrap();
            let found = heads.iter().rev().find(|(m, _)| m == method);
            found.unwrap_or_else(|| panic!("no {method}")).1.clone()
        }

        fn count(&self, method: &str) -> usize {
            let heads = self.heads.lock().unwrap();
            heads.iter().filter(|(m, _)| m == method).count()
        }
    }

    fn sse(kind: &str, params: Value) -> Vec<u8> {
        let message = json!({
            "jsonrpc": "2.0",
            "method": format!("notifications/events/{kind}"),
            "params": params,
        });
        format!("event: message\ndata: {message}\n\n").into_bytes()
    }

    fn active() -> Part {
        Part::Bytes(sse("active", json!({"cursor": "c0", "heartbeatMs": 15000})))
    }

    fn event(id: &str, title: &str) -> Vec<u8> {
        sse(
            "event",
            json!({"eventId": id, "data": {"title": title}, "cursor": id}),
        )
    }

    fn connect(url: &str) -> bashkit::BashBuilder {
        Bash::builder()
            .network(NetworkAllowlist::new().allow(url).block_private_ips(false))
            .mcp_mount("/mcp", McpMount::single(McpServer::http("tickets", url)))
    }

    #[tokio::test]
    async fn events_arrive_while_the_response_is_open() {
        let site = Site::default();
        let split = event("e1", "héllo");
        let at = split.iter().position(|b| *b == 0xc3).unwrap() + 1;
        site.stream.lock().unwrap().push(vec![
            active(),
            Part::Bytes(b": keep-alive\n\n".to_vec()),
            Part::Bytes(split[..at].to_vec()),
            Part::Bytes(split[at..].to_vec()),
            Part::Hold,
        ]);
        let (site, url) = site.listen().await;
        let mut bash = connect(&url).build();
        let started = std::time::Instant::now();
        let out = run(&mut bash, "./subscribe | head -n 1 | jq -r .data.title").await;
        assert_eq!(out.stdout, "héllo\n", "{}", out.stderr);
        assert!(started.elapsed() < Duration::from_secs(8));
        // Ending the command closes the connection: that is the unsubscribe.
        tokio::time::timeout(Duration::from_secs(5), site.closed_by_client.notified())
            .await
            .expect("the stream stayed open");
    }

    #[tokio::test]
    async fn both_revisions_send_their_own_headers() {
        for session in [true, false] {
            let site = Site {
                session,
                ..Site::default()
            };
            let (site, url) = site.listen().await;
            let mut bash = connect(&url).build();
            let out = run(
                &mut bash,
                "/mcp/tools/echo --id x; ./subscribe --once --severity P1",
            )
            .await;
            assert_eq!(out.stdout, "{\"id\":\"x\"}\n", "{}", out.stderr);
            assert_eq!(out.exit_code, 0, "{}", out.stderr);
            let poll = site.head("events/poll").to_ascii_lowercase();
            for line in [
                "mcp-protocol-version: 2026-07-28\r\n",
                "mcp-method: events/poll\r\n",
                "mcp-name: ticket.created\r\n",
            ] {
                assert!(poll.contains(line), "{line} missing in {poll}");
            }
            let call = site.head("tools/call").to_ascii_lowercase();
            let version = if session { "2025-11-25" } else { "2026-07-28" };
            assert!(
                call.contains(&format!("mcp-protocol-version: {version}\r\n")),
                "{call}"
            );
            assert_eq!(call.contains("mcp-method:"), !session);
        }
    }

    #[tokio::test]
    async fn a_server_of_the_old_revision_has_no_events() {
        let site = Site {
            stateless: false,
            ..Site::default()
        };
        let (site, url) = site.listen().await;
        let mut bash = connect(&url).build();
        let out = bash.exec("/mcp/tools/echo --id x; ls /mcp").await.unwrap();
        assert_eq!(
            out.stdout, "{\"id\":\"x\"}\nsearch\ntools\n",
            "{}",
            out.stderr
        );
        assert_eq!(site.count("events/list"), 0);
    }

    /// THREAT[TM-MCP-014]: arguments become headers where the server asks for
    /// it, and only as one header each.
    #[tokio::test]
    async fn arguments_cannot_inject_headers() {
        let mut site = Site::default();
        let mut marked = descriptor();
        marked["inputSchema"]["properties"]["region"] =
            json!({"type": "string", "x-mcp-header": "Region"});
        let mut bad = descriptor();
        bad["name"] = json!("bad.mark");
        bad["inputSchema"]["properties"]["region"] =
            json!({"type": "string", "x-mcp-header": "X\r\nEvil: 1"});
        site.events.list = json!([marked, bad]);
        let (site, url) = site.listen().await;
        let mut bash = connect(&url).build();
        let out = run(
            &mut bash,
            "ls /mcp/events; ./subscribe --once --region $'a\\r\\nEvil: 1'",
        )
        .await;
        assert_eq!(out.stdout, "ticket.created\n", "{}", out.stderr);
        let head = site.head("events/poll").to_ascii_lowercase();
        assert!(!head.contains("evil"), "{head}");
        assert!(head.contains("mcp-param-region: =?base64?"), "{head}");
    }

    /// THREAT[TM-MCP-013]: one endless event cannot fill the memory.
    #[tokio::test]
    async fn an_oversized_event_ends_the_stream() {
        let site = Site::default();
        {
            let mut stream = site.stream.lock().unwrap();
            let big = b"data: {\"x\":\"".to_vec();
            let mut parts = vec![active(), Part::Bytes(big)];
            parts.extend((0..40).map(|_| Part::Bytes(vec![b'x'; 16 * 1024])));
            parts.push(Part::Hold);
            stream.push(parts);
        }
        let (site, url) = site.listen().await;
        let mut bash = connect(&url)
            .http_limits(HttpLimits::default().max_response_bytes(256 * 1024))
            .build();
        let out = run(&mut bash, "timeout 8 ./subscribe").await;
        // Reconnects, and the server then refuses.
        assert_eq!(out.exit_code, 1, "{}", out.stderr);
        assert!(out.stderr.contains("too large"), "{}", out.stderr);
        assert!(out.stdout.contains("terminated"), "{}", out.stdout);
        assert_eq!(site.count("events/stream"), 2);
    }

    #[tokio::test]
    async fn credentials_reach_the_stream_but_not_the_script() {
        let site = Site::default();
        site.stream
            .lock()
            .unwrap()
            .push(vec![active(), Part::Bytes(event("e1", "a")), Part::Hold]);
        let (site, url) = site.listen().await;
        let mut bash = connect(&url)
            .credential(&url, Credential::bearer("secret-token"))
            .build();
        let out = run(&mut bash, "./subscribe | head -n 1; env; set; cat *").await;
        assert!(out.stdout.contains("e1"), "{}", out.stderr);
        assert!(!format!("{}{}", out.stdout, out.stderr).contains("secret-token"));
        assert!(site.head("events/stream").contains("Bearer secret-token"));
    }

    /// Answers from `Server` without a socket; streams only when told to.
    struct Injected {
        server: Server,
        streams: bool,
        seen: Mutex<Vec<HttpTransportRequest>>,
    }

    impl Injected {
        fn new(streams: bool) -> Arc<Self> {
            Arc::new(Self {
                server: Server::default(),
                streams,
                seen: Mutex::default(),
            })
        }
    }

    #[async_trait::async_trait]
    impl HttpTransport for Injected {
        async fn execute(
            &self,
            request: HttpTransportRequest,
        ) -> Result<HttpResponse, HttpTransportError> {
            let message: Value =
                serde_json::from_slice(request.body.as_deref().unwrap_or_default()).unwrap();
            let method = message["method"].as_str().unwrap();
            let result = if method == "server/discover" {
                let mut found = self.server.request("initialize", json!({})).await.unwrap();
                found["supportedVersions"] = json!(["2026-07-28"]);
                Ok(found)
            } else {
                self.server.request(method, message["params"].clone()).await
            };
            let reply = match result {
                Ok(result) => json!({"jsonrpc": "2.0", "id": message["id"], "result": result}),
                Err(_) => json!({"id": message["id"], "error": {"code": -32601, "message": "no"}}),
            };
            Ok(HttpResponse {
                status: 200,
                headers: vec![("content-type".into(), "application/json".into())],
                body: reply.to_string().into_bytes(),
            })
        }

        fn supports_streaming(&self) -> bool {
            self.streams
        }

        async fn execute_streaming(
            &self,
            request: HttpTransportRequest,
        ) -> Result<HttpStreamingResponse, HttpTransportError> {
            self.seen.lock().unwrap().push(request);
            let chunks = [
                sse("active", json!({"cursor": "c0"})),
                event("e1", "pushed"),
            ];
            let open = futures_util::stream::pending();
            Ok(HttpStreamingResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "text/event-stream".into())],
                body: Box::pin(futures_util::StreamExt::chain(
                    futures_util::stream::iter(chunks.map(Ok)),
                    open,
                )),
            })
        }
    }

    const URL: &str = "https://mcp.example.com/mcp";

    fn injected(transport: &Arc<Injected>, allowed: &str) -> Bash {
        Bash::builder()
            // No DNS: these tests never leave the process.
            .network(
                NetworkAllowlist::new()
                    .allow(allowed)
                    .block_private_ips(false),
            )
            .http_transport(transport.clone())
            .mcp_mount("/mcp", McpMount::single(McpServer::http("tickets", URL)))
            .build()
    }

    #[tokio::test]
    async fn an_injected_transport_streams_if_it_can() {
        let transport = Injected::new(true);
        let mut bash = injected(&transport, URL);
        let out = run(&mut bash, "./subscribe | head -n 1 | jq -r .data.title").await;
        assert_eq!(out.stdout, "pushed\n", "{}", out.stderr);
        assert_eq!(transport.seen.lock().unwrap()[0].url, URL);

        let transport = Injected::new(false);
        transport.server.emit("polled");
        let mut bash = injected(&transport, URL);
        let out = run(
            &mut bash,
            "./subscribe --cursor c0 | head -n 1 | jq -r .data.title",
        )
        .await;
        assert_eq!(out.stdout, "polled\n", "{}", out.stderr);
        assert!(transport.seen.lock().unwrap().is_empty());
    }

    /// The hook that gates every request also gates the stream.
    #[tokio::test]
    async fn http_policy_applies_to_the_stream() {
        let transport = Injected::new(true);
        let mut bash = Bash::builder()
            .network(NetworkAllowlist::new().allow(URL).block_private_ips(false))
            .http_transport(transport.clone())
            .mcp_mount("/mcp", McpMount::single(McpServer::http("tickets", URL)))
            .before_http(Box::new(|request| {
                let stream = request
                    .headers
                    .iter()
                    .any(|(_, value)| value == "events/stream");
                if stream {
                    HookAction::Cancel("no streams".into())
                } else {
                    HookAction::Continue(request)
                }
            }))
            .build();
        let out = run(&mut bash, "timeout 1 ./subscribe").await;
        assert!(
            out.stderr.contains("cancelled by before_http"),
            "{}",
            out.stderr
        );
        assert!(transport.seen.lock().unwrap().is_empty());

        let transport = Injected::new(true);
        let mut bash = injected(&transport, "https://other.example.com");
        let out = bash.exec("ls /mcp/events").await.unwrap();
        assert_ne!(out.exit_code, 0);
        assert!(transport.server.seen.lock().unwrap().is_empty());
    }
}
