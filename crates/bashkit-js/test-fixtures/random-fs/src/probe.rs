//! A command as an add-on package brings it: its own binary, its own bashkit.

use bashkit::{Command, CommandContext, CommandStatus, HttpMethod, Result, async_trait};
use std::path::Path;

/// `probe upper`, `probe save FILE`, `probe get URL`, `probe sleep`.
pub struct Probe;

#[async_trait]
impl Command for Probe {
    async fn execute(&self, ctx: CommandContext<'_>) -> Result<CommandStatus> {
        let args: Vec<&str> = ctx.args.iter().map(String::as_str).collect();
        match args.as_slice() {
            ["upper"] => {
                while let Some(mut chunk) = ctx.stdin.read_chunk().await? {
                    chunk.make_ascii_uppercase();
                    ctx.stdout.write_all(&chunk).await?;
                }
            }
            ["save", path] => {
                ctx.fs
                    .write_file(&ctx.cwd.join(Path::new(path)), b"saved\n")
                    .await?;
            }
            ["get", url] => {
                let Some(http) = &ctx.http_client else {
                    ctx.stderr.write_all(b"probe: no network\n").await?;
                    return Ok(CommandStatus::with_code(3));
                };
                match http.request(HttpMethod::Get, url, None).await {
                    Ok(response) => ctx.stdout.write_all(&response.body).await?,
                    Err(error) => {
                        ctx.stderr
                            .write_all(format!("probe: {error}\n").as_bytes())
                            .await?;
                        return Ok(CommandStatus::with_code(1));
                    }
                }
            }
            ["sleep"] => std::future::pending().await,
            _ => return Ok(CommandStatus::with_code(2)),
        }
        Ok(CommandStatus::with_code(0))
    }

    fn llm_hint(&self) -> Option<&'static str> {
        Some("probe: Test command of an add-on.")
    }
}
