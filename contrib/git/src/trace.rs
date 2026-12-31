//! `GIT_TRACE` and its relatives: what a command does, written to a file or
//! to standard error.
//!
//! Decision: this follows the outer form of git's traces, so scripts that ask
//! for one find it. What runs inside one process here, such as `fetch` in
//! `pull`, does not show up as a process of its own.

use crate::error::Res;
use crate::host::Host;

/// Write `text` to where the variable points, if it is set.
async fn write(host: &Host, variable: &str, text: &str) -> Res<()> {
    match host.var(variable) {
        None | Some("" | "0" | "false" | "no" | "off") => Ok(()),
        Some("1" | "2" | "true" | "yes" | "on") => host.err(text).await,
        Some(path) if path.starts_with('/') => {
            let mut path = host.resolve(path);
            if host.is_dir(&path).await? {
                // One file for each command in a directory.
                path = bashkit::vfs_join(&path, session(host));
            }
            match host.append(&path, text.as_bytes()).await {
                Err(e) if e.is_recoverable() => {
                    host.err(format!("warning: could not open '{}' for tracing: {}\n", path.display(), e.text())).await
                }
                other => other,
            }
        }
        Some(other) => {
            host.err(format!(
                "warning: unknown trace value for '{variable}': {other}\n         If you want to trace into a file, then please set {variable}\n         to an absolute pathname (starting with /)\n"
            ))
            .await
        }
    }
}

fn wanted(host: &Host, variable: &str) -> bool {
    !matches!(
        host.var(variable),
        None | Some("" | "0" | "false" | "no" | "off")
    )
}

fn session(host: &Host) -> String {
    let start = crate::date::utc(host.now()).replace(['-', ':', 'Z'], "");
    format!("{start}.000000Z-H00000000-P00000001")
}

fn clock(host: &Host) -> String {
    let second = host.now().rem_euclid(86400);
    format!(
        "{:02}:{:02}:{:02}.000000",
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Words as a shell would take them.
fn quoted(args: &[String]) -> String {
    let plain = |w: &String| {
        !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+,-./:=@_^".contains(c))
    };
    args.iter()
        .map(|w| {
            format!(
                " {}",
                if plain(w) {
                    w.clone()
                } else {
                    crate::object::sq(w)
                }
            )
        })
        .collect()
}

/// Whether this command writes any trace: most do not, and should not pay.
pub(crate) fn is_on(host: &Host) -> bool {
    [
        "GIT_TRACE",
        "GIT_TRACE2",
        "GIT_TRACE2_EVENT",
        "GIT_TRACE2_PERF",
    ]
    .iter()
    .any(|v| wanted(host, v))
        || wanted(host, "GIT_TRACE_PACKET")
}

/// The command begins. `at`: where its name is in `args`.
pub(crate) async fn start(host: &Host, args: &[String], at: usize) -> Res<()> {
    let time = clock(host);
    let name = args.get(at).map_or("", String::as_str);
    let words = quoted(&args[at.min(args.len())..]);
    if wanted(host, "GIT_TRACE") {
        write(
            host,
            "GIT_TRACE",
            &format!("{time} git.c:476               trace: built-in: git{words}\n"),
        )
        .await?;
    }
    // The file is there even when no packet is sent.
    write(host, "GIT_TRACE_PACKET", "").await?;
    let all = quoted(args);
    if wanted(host, "GIT_TRACE2") {
        let text = format!(
            "{time} common-main.c:50                  version {0}\n{time} common-main.c:51                  start git{all}\n{time} git.c:476                         cmd_name {name} ({name})\n",
            crate::UPSTREAM_VERSION
        );
        write(host, "GIT_TRACE2", &text).await?;
    }
    if wanted(host, "GIT_TRACE2_PERF") {
        let line = |event: &str, rest: &str| {
            format!(
                "{time} common-main.c:50             | d0 | main                     | {event:<12} |     |           |           |              | {rest}\n"
            )
        };
        let text = line("version", crate::UPSTREAM_VERSION)
            + &line("start", &format!("git{all}"))
            + &line("cmd_name", &format!("{name} ({name})"));
        write(host, "GIT_TRACE2_PERF", &text).await?;
    }
    if wanted(host, "GIT_TRACE2_EVENT") {
        let head = head(host, "version");
        let argv: Vec<String> = std::iter::once("\"git\"".to_string())
            .chain(args.iter().map(|a| json(a)))
            .collect();
        let text = format!(
            "{head},\"evt\":\"4\",\"exe\":{}}}\n{},\"t_abs\":0.000000,\"argv\":[{}]}}\n{},\"name\":{},\"hierarchy\":{}}}\n",
            json(crate::UPSTREAM_VERSION),
            self::head(host, "start"),
            argv.join(","),
            self::head(host, "cmd_name"),
            json(name),
            json(name)
        );
        write(host, "GIT_TRACE2_EVENT", &text).await?;
    }
    Ok(())
}

fn head(host: &Host, event: &str) -> String {
    let session = session(host);
    let time = crate::date::utc(host.now()).replace('Z', "");
    format!(
        "{{\"event\":\"{event}\",\"sid\":\"{session}\",\"thread\":\"main\",\"time\":\"{time}.000000Z\",\"file\":\"git.c\",\"line\":1"
    )
}

/// The command ends.
pub(crate) async fn end(host: &Host, code: i32) -> Res<()> {
    let time = clock(host);
    if wanted(host, "GIT_TRACE2") {
        write(
            host,
            "GIT_TRACE2",
            &format!(
                "{time} git.c:767                         exit elapsed:0.000000 code:{code}\n"
            ),
        )
        .await?;
    }
    if wanted(host, "GIT_TRACE2_PERF") {
        let text = format!(
            "{time} git.c:767                    | d0 | main                     | exit         |     |  0.000000 |           |              | code:{code}\n"
        );
        write(host, "GIT_TRACE2_PERF", &text).await?;
    }
    if wanted(host, "GIT_TRACE2_EVENT") {
        let text = format!(
            "{},\"t_abs\":0.000000,\"code\":{code}}}\n{},\"t_abs\":0.000000,\"code\":{code}}}\n",
            head(host, "exit"),
            head(host, "atexit")
        );
        write(host, "GIT_TRACE2_EVENT", &text).await?;
    }
    Ok(())
}

/// Packets of a request (`>`) or a reply (`<`). Pack data is left out.
pub(crate) async fn packets(host: &Host, program: &str, way: char, body: &[u8]) -> Res<()> {
    if !wanted(host, "GIT_TRACE_PACKET") {
        return Ok(());
    }
    let time = clock(host);
    let mut out = String::new();
    let mut rest = body;
    while rest.len() >= 4 {
        let Some(len) = std::str::from_utf8(&rest[..4])
            .ok()
            .and_then(|h| usize::from_str_radix(h, 16).ok())
        else {
            break;
        };
        let used = len.max(4);
        let Some(data) = rest.get(4..used) else { break };
        let text = match data.first() {
            None => format!("{len:04x}"),
            Some(1) if data.len() > 5 => "PACK ...".into(),
            Some(_) => String::from_utf8_lossy(data)
                .trim_end_matches('\n')
                .replace('\0', "\\0"),
        };
        out.push_str(&format!(
            "{time} pkt-line.c:85           packet: {program:>12}{way} {text}\n"
        ));
        rest = &rest[used..];
        if out.len() > 1 << 20 {
            break;
        }
    }
    write(host, "GIT_TRACE_PACKET", &out).await
}
