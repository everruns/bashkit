//! Port of mcpfs `examples/fuse-multi`: two MCP servers in one mount, with
//! per-server trees and merged `tools/` and `search`.
//!
//! Run: `cargo run -p bashkit --features mcpfs --example mcpfs_multi`
//!
//! Upstream mounts `tests/mcp_server.py --fixture-name alpha|beta` over FUSE.
//! Here the same fixture runs in-process, and the same script runs in Bashkit.

use std::sync::Arc;

use bashkit::mcpfs::testing::FixtureClient;
use bashkit::{Bash, McpMount, McpServer};

#[tokio::main(flavor = "current_thread")]
async fn main() -> bashkit::Result<()> {
    let mount = McpMount::new()
        .server(McpServer::client(
            "alpha",
            Arc::new(FixtureClient::new("alpha")),
        ))
        .server(McpServer::client(
            "beta",
            Arc::new(FixtureClient::new("beta")),
        ));
    let mut bash = Bash::builder().mcp_mount("/mnt/mcp", mount).build();

    // Same steps as upstream `show_demo`.
    let script = r#"
set -euo pipefail
mount=/mnt/mcp
ls "$mount"
ls "$mount/alpha/tools"
ls "$mount/beta/tools"
"$mount/search" --tools 'return the arguments'
"$mount/tools/alpha:do_stuff" --foo 7
"$mount/tools/beta:do_stuff" --foo 8
"$mount/tools/beta_only" --foo 9
"#;
    let out = bash.exec(script).await?;
    print!("{}", out.stdout);
    eprint!("{}", out.stderr);
    assert_eq!(out.exit_code, 0, "demo script failed");
    assert!(out.stdout.ends_with("\"foo\":9}\n"));
    Ok(())
}
