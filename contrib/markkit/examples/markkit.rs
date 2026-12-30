//! The `markkit` command in a shell: the standalone CLI inside the sandbox.
//!
//! ```bash
//! cargo run --example markkit
//! # also fetch a real page through the network allowlist:
//! LIVE_URL=https://example.com cargo run --example markkit
//! ```
//!
//! The offline part serves a page from an in-process `HttpTransport`, so it is
//! deterministic in CI and still exercises the real request path (allowlist,
//! redirects, response limits). Each step asserts its result.

use std::sync::Arc;

use async_trait::async_trait;
use bashkit::{
    Bash, HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest, NetworkAllowlist,
};
use bashkit_markkit::Markkit;

/// Stand-in for a web server: `/docs` redirects to `/docs/intro`, which serves HTML.
struct DocsSite;

#[async_trait]
impl HttpTransport for DocsSite {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let html = |body: &str| HttpResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into())],
            body: body.as_bytes().to_vec(),
        };
        Ok(if request.url.ends_with("/docs") {
            HttpResponse {
                status: 302,
                headers: vec![("Location".into(), "/docs/intro".into())],
                body: vec![],
            }
        } else if request.url.ends_with("/docs/intro") {
            html(
                "<html><head><title>Intro</title></head><body>\
                 <nav>skip me</nav><main><h1>Getting started</h1>\
                 <p>Install with <code>cargo add bashkit</code>.</p></main></body></html>",
            )
        } else {
            HttpResponse {
                status: 404,
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: b"not found".to_vec(),
            }
        })
    }
}

fn step(title: &str, r: &bashkit::ExecResult) {
    println!("--- {title} (exit {})", r.exit_code);
    print!("{}", r.stdout);
    if !r.stderr.is_empty() {
        print!("stderr: {}", r.stderr);
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    const SITE: &str = "http://93.184.216.34";
    let mut bash = Bash::builder()
        .builtin("markkit", Box::new(Markkit))
        .network(NetworkAllowlist::new().allow(SITE))
        .http_transport(Arc::new(DocsSite))
        .build();

    // 1. A file in the VFS -> Markdown.
    let r = bash
        .exec(
            r#"mkdir -p /work && cd /work
               printf '<h1>Report</h1><ul><li>alpha</li><li>beta</li></ul>' > report.html
               markkit extract report.html --file"#,
        )
        .await?;
    step("markkit extract report.html --file", &r);
    anyhow::ensure!(r.exit_code == 0 && r.stdout.contains("# Report"));
    anyhow::ensure!(r.stdout.contains("- alpha"));

    // 2. Pipeline stdin, JSON output, piped into jq.
    let r = bash
        .exec(r#"echo '<p>Hello <b>world</b></p>' | markkit extract - --json | jq -r .markdown"#)
        .await?;
    step("markkit extract - --json | jq", &r);
    anyhow::ensure!(r.exit_code == 0 && r.stdout.contains("Hello **world**"));

    // 3. markkit on a URL: the redirect hop is re-checked against the allowlist.
    let r = bash
        .exec(&format!("markkit extract {SITE}/docs --main-content"))
        .await?;
    step("markkit extract URL --main-content", &r);
    anyhow::ensure!(r.exit_code == 0 && r.stdout.contains("# Getting started"));
    anyhow::ensure!(!r.stdout.contains("skip me"));

    // Optional: a real page over the network, e.g. LIVE_URL=https://example.com
    if let Ok(url) = std::env::var("LIVE_URL") {
        let origin = url.split('/').take(3).collect::<Vec<_>>().join("/");
        let mut live = Bash::builder()
            .builtin("markkit", Box::new(Markkit))
            .network(NetworkAllowlist::new().allow(&origin))
            .build();
        let r = live.exec(&format!("markkit extract {url}")).await?;
        step("LIVE markkit extract", &r);
        anyhow::ensure!(r.exit_code == 0, "live markkit failed");
    }

    println!("ok");
    Ok(())
}
