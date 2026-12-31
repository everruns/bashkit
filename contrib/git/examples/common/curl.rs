//! Requests through the `curl` program. bashkit's own client ignores the proxies
//! of the host on purpose, and a machine that measures or records may be behind
//! one. A test tool: hosts of untrusted scripts keep the built-in client.

use std::io::Write;
use std::process::{Command, Stdio};

use bashkit::{HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest};

pub struct Curl;

#[async_trait::async_trait]
impl HttpTransport for Curl {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        send(&request).map_err(|e| HttpTransportError::Transport(e.to_string()))
    }
}

fn send(request: &HttpTransportRequest) -> std::io::Result<HttpResponse> {
    let mut curl = Command::new("curl");
    curl.args([
        "-q",
        "-sS",
        "--http1.1",
        "--suppress-connect-headers",
        "-D",
        "/dev/stderr",
        "-o",
        "-",
        "-X",
    ]);
    curl.arg(format!("{:?}", request.method).to_uppercase());
    for (name, value) in &request.headers {
        curl.arg("-H").arg(format!("{name}: {value}"));
    }
    if request.body.is_some() {
        curl.args(["-H", "Expect:", "--data-binary", "@-"]);
    }
    let mut child = curl
        .arg("--url")
        .arg(&request.url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    let body = request.body.clone().unwrap_or_default();
    let feed = std::thread::spawn(move || stdin.write_all(&body));
    let done = child.wait_with_output()?;
    let _ = feed.join();
    let head = String::from_utf8_lossy(&done.stderr);
    // The last block: an interim answer may come first.
    let block = head
        .trim_end()
        .rsplit("\r\n\r\n")
        .next()
        .unwrap_or_default();
    let mut lines = block.lines();
    let status = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok());
    let Some(status) = status.filter(|_| done.status.success()) else {
        return Err(std::io::Error::other(head.trim().to_string()));
    };
    let headers = lines
        .filter_map(|l| l.split_once(": "))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.to_string()))
        .collect();
    Ok(HttpResponse {
        status,
        headers,
        body: done.stdout,
    })
}
