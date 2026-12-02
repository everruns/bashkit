//! `git remote-http(s)`: git's remote-helper protocol served by the host.
//!
//! Decisions:
//! - The helper offers only `connect`; git then runs its own fetch and push
//!   code over the helper's pipes, and the helper turns each request into one
//!   smart-HTTP POST. Every request goes through Bashkit's `HttpClient`
//!   (allowlist, credentials, hooks, the embedder's transport, size cap).
//! - Fetch asks for protocol v2, whose requests end at a flush and stand
//!   alone. Push (receive-pack, v0) sends one request: the commands, then the
//!   pack until git closes its end; a push that only deletes has no pack.
//! - Servers without protocol v2 are not supported for fetch.

use std::sync::{Arc, Mutex};

use super::super::wasi_host::{Fd, Output, Pipe, lock};
use crate::network::{HttpClient, Method};

pub(super) struct Helper {
    url: String,
    /// The embedder's verdict on `url` (`GitConfig` remote allowlist).
    allowed: Result<(), String>,
    http: Option<Arc<HttpClient>>,
    input: Option<Arc<Pipe>>,
    output: Option<Arc<Pipe>>,
    stderr: Arc<Mutex<Output>>,
    buf: Vec<u8>,
    _stdio: [Option<Fd>; 3],
}

const ZERO_ID: &str = "0000000000000000000000000000000000000000";

impl Helper {
    pub(super) fn new(
        url: String,
        allowed: Result<(), String>,
        http: Option<Arc<HttpClient>>,
        stdio: [Option<Fd>; 3],
        stderr: Arc<Mutex<Output>>,
    ) -> Self {
        let pipe = |fd: &Option<Fd>| match fd {
            Some(Fd::Pipe(end)) => Some(end.pipe().clone()),
            _ => None,
        };
        Self {
            url: url.trim_end_matches('/').to_string(),
            allowed,
            http,
            input: pipe(&stdio[0]),
            output: pipe(&stdio[1]),
            stderr,
            buf: Vec::new(),
            _stdio: stdio,
        }
    }

    /// Serve git until it closes the connection; the exit code.
    pub(super) async fn run(mut self) -> i32 {
        loop {
            let Some(line) = self.read_line().await else {
                return 0;
            };
            let result = if line == "capabilities" {
                self.write(b"connect\n\n").await
            } else if let Some(service) = line.strip_prefix("connect ") {
                let service = service.to_string();
                let r = self.connect(&service).await;
                if let Err(msg) = &r {
                    let text = format!("fatal: unable to access '{}': {msg}\n", self.url);
                    lock(&self.stderr).write(false, text.as_bytes());
                }
                return i32::from(r.is_err()) * 128;
            } else {
                Ok(())
            };
            if result.is_err() || line.is_empty() {
                return 0;
            }
        }
    }

    async fn connect(&mut self, service: &str) -> Result<(), String> {
        // THREAT[TM-GIT-001]: only remotes the embedder allowed are contacted.
        self.allowed.clone()?;
        if service != "git-upload-pack" && service != "git-receive-pack" {
            return Err(format!("unsupported service {service}"));
        }
        let fetch = service == "git-upload-pack";
        let url = format!("{}/info/refs?service={service}", self.url);
        let mut adv = self
            .request(Method::Get, &url, None, fetch, service)
            .await?;
        // Smart HTTP prefixes `# service=...` and a flush; connect does not.
        if adv.get(4) == Some(&b'#') {
            let len = pkt_len(&adv).ok_or("bad advertisement")?;
            if adv.get(len..len + 4) == Some(b"0000") {
                adv.drain(..len + 4);
            }
        }
        self.write(b"\n").await?;
        self.write(&adv).await?;
        loop {
            let req = if fetch {
                self.read_request().await
            } else {
                self.read_push().await
            };
            let Some(req) = req else { return Ok(()) };
            if req == b"0000" {
                continue;
            }
            let url = format!("{}/{service}", self.url);
            let reply = self
                .request(Method::Post, &url, Some(&req), fetch, service)
                .await?;
            self.write(&reply).await?;
            if !fetch {
                return Ok(());
            }
        }
    }

    async fn request(
        &self,
        method: Method,
        url: &str,
        body: Option<&[u8]>,
        v2: bool,
        service: &str,
    ) -> Result<Vec<u8>, String> {
        // THREAT[TM-GIT-020]: credentials are added by HttpClient here, never seen by git.
        let http = self.http.as_ref().ok_or("network access not configured")?;
        let mut headers = Vec::new();
        if v2 {
            headers.push(("Git-Protocol".to_string(), "version=2".to_string()));
        }
        if body.is_some() {
            headers.push((
                "Content-Type".to_string(),
                format!("application/x-{service}-request"),
            ));
            headers.push((
                "Accept".to_string(),
                format!("application/x-{service}-result"),
            ));
        }
        let resp = http
            .request_with_timeouts(method, url, body, &headers, None, None)
            .await
            .map_err(|e| e.to_string())?;
        if resp.status != 200 {
            return Err(format!("The requested URL returned error: {}", resp.status));
        }
        Ok(resp.body)
    }

    // THREAT[TM-GIT-019]: pkt-lines from either side are untrusted; reads end at EOF.
    /// One protocol v2 request: packets up to and including a flush.
    async fn read_request(&mut self) -> Option<Vec<u8>> {
        let mut req = Vec::new();
        loop {
            let pkt = self.read_pkt().await?;
            let flush = pkt == b"0000";
            req.extend_from_slice(&pkt);
            if flush {
                return Some(req);
            }
        }
    }

    /// A receive-pack request: commands, a flush, then the pack unless every
    /// command deletes.
    async fn read_push(&mut self) -> Option<Vec<u8>> {
        let mut req = Vec::new();
        let mut pack = false;
        loop {
            let pkt = self.read_pkt().await?;
            req.extend_from_slice(&pkt);
            if pkt == b"0000" {
                break;
            }
            let new = pkt.get(4 + 41..4 + 81).unwrap_or_default();
            pack |= new != ZERO_ID.as_bytes();
        }
        if pack {
            req.append(&mut self.buf);
            while let Some(pipe) = &self.input {
                let chunk = pipe.read(64 * 1024).await;
                if chunk.is_empty() {
                    break;
                }
                req.extend_from_slice(&chunk);
            }
        }
        Some(req)
    }

    async fn read_pkt(&mut self) -> Option<Vec<u8>> {
        self.fill(4).await?;
        let len = pkt_len(&self.buf)?;
        let len = if len < 4 { 4 } else { len };
        self.fill(len).await?;
        Some(self.buf.drain(..len).collect())
    }

    async fn read_line(&mut self) -> Option<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                return Some(String::from_utf8_lossy(&line[..i]).into_owned());
            }
            if !self.more().await {
                return None;
            }
        }
    }

    async fn fill(&mut self, n: usize) -> Option<()> {
        while self.buf.len() < n {
            if !self.more().await {
                return None;
            }
        }
        Some(())
    }

    async fn more(&mut self) -> bool {
        let Some(pipe) = &self.input else {
            return false;
        };
        let chunk = pipe.read(64 * 1024).await;
        self.buf.extend_from_slice(&chunk);
        !chunk.is_empty()
    }

    async fn write(&self, mut data: &[u8]) -> Result<(), String> {
        let pipe = self.output.as_ref().ok_or("no output")?;
        while !data.is_empty() {
            let n = pipe.write(data).await.map_err(|_| "broken pipe")?;
            data = &data[n..];
        }
        Ok(())
    }
}

/// Length of the pkt-line at the start of `buf` (0-3 are special packets).
fn pkt_len(buf: &[u8]) -> Option<usize> {
    let hex = std::str::from_utf8(buf.get(..4)?).ok()?;
    usize::from_str_radix(hex, 16).ok()
}

/// Run the helper on untrusted input: bytes before the first NUL are every
/// server reply, the rest is what git writes. It must end, without panicking.
/// Used by the `git_remote_fuzz` target.
pub(crate) fn check_helper(data: &[u8]) {
    use super::super::wasi_host::PipeEnd;
    use crate::network::{
        HttpTransport, HttpTransportError, HttpTransportRequest, NetworkAllowlist,
    };

    struct Fixed(Vec<u8>);

    #[async_trait::async_trait]
    impl HttpTransport for Fixed {
        async fn execute(
            &self,
            _: HttpTransportRequest,
        ) -> Result<crate::network::Response, HttpTransportError> {
            Ok(crate::network::Response {
                status: 200,
                headers: Vec::new(),
                body: self.0.clone(),
            })
        }
    }

    let split = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    let server = data[..split].to_vec();
    let client = data.get(split + 1..).unwrap_or_default().to_vec();
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return;
    };
    rt.block_on(async move {
        let mut http = HttpClient::new(NetworkAllowlist::allow_all());
        http.set_transport(Arc::new(Fixed(server)));
        let (stdin, from_git) = PipeEnd::pair();
        let (to_git, stdout) = PipeEnd::pair();
        let writer = tokio::spawn(async move {
            let mut rest = &client[..];
            while !rest.is_empty() {
                match from_git.pipe().write(rest).await {
                    Ok(n) => rest = &rest[n..],
                    Err(_) => break,
                }
            }
        });
        let reader =
            tokio::spawn(async move { while !to_git.pipe().read(64 * 1024).await.is_empty() {} });
        let helper = Helper::new(
            "https://git.test/repo.git".to_string(),
            Ok(()),
            Some(Arc::new(http)),
            [Some(Fd::Pipe(stdin)), Some(Fd::Pipe(stdout)), None],
            Arc::new(Mutex::new(Output::default())),
        );
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), helper.run()).await;
        assert!(ended.is_ok(), "remote helper did not end");
        writer.abort();
        reader.abort();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_ends_on_any_input() {
        for case in [
            &b""[..],
            b"\0",
            b"0000\0capabilities\n\nconnect git-upload-pack\n",
            b"001e# service=git-upload-pack\n0000\0connect git-upload-pack\n0009abc\n0000",
            b"zzzz\0connect git-receive-pack\n00ffshort",
            b"0004\0connect git-upload-pack\n0001000200030000",
        ] {
            check_helper(case);
        }
    }

    #[test]
    fn pkt_len_rejects_non_hex() {
        assert_eq!(pkt_len(b"000a"), Some(10));
        assert_eq!(pkt_len(b"zzzz"), None);
        assert_eq!(pkt_len(b"00"), None);
    }
}
