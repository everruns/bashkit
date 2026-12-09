//! Port of mcpfs `examples/fuse-single`: one MCP server mounted at a path.
//!
//! Run: `cargo run -p bashkit --features mcpfs --example mcpfs_single`
//!
//! Upstream mounts `tests/mcp_server.py` over FUSE and runs a demo script.
//! Here the same fixture runs in-process (`FixtureClient`), and the same
//! script runs in Bashkit.

use std::sync::Arc;

use bashkit::mcpfs::testing::FixtureClient;
use bashkit::{Bash, McpMount, McpServer};

#[tokio::main(flavor = "current_thread")]
async fn main() -> bashkit::Result<()> {
    let client = Arc::new(FixtureClient::new(""));
    let mut bash = Bash::builder()
        .mcp_mount(
            "/mnt/mcp",
            McpMount::single(McpServer::client("demo", client)),
        )
        .build();

    // Same steps as upstream `show_demo`.
    let script = r#"
set -euo pipefail
mount=/mnt/mcp
ls "$mount"
"$mount/search" --tools 'return the arguments'
dd if="$mount/resources/foo/a/b/c" status=none
cat "$mount/skills/org/demo/SKILL.md"
"$mount/tools/do_stuff" --foo 7
"#;
    let out = bash.exec(script).await?;
    print!("{}", out.stdout);
    eprint!("{}", out.stderr);
    assert_eq!(out.exit_code, 0, "demo script failed");
    assert!(out.stdout.ends_with("{\"foo\":7}\n"));
    Ok(())
}
