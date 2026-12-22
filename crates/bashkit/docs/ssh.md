# SSH Support

Bashkit provides `ssh`, `scp`, and `sftp` builtins for remote command execution
and file transfer over SSH. The default transport uses [russh](https://crates.io/crates/russh).

**See also:** [`knowledge/integrations/ssh-support.md`][spec]

## Quick Start

```rust,no_run
use bashkit::{Bash, SshConfig};

# #[tokio::main]
# async fn main() -> bashkit::Result<()> {
let mut bash = Bash::builder()
    .ssh(SshConfig::new().allow("supabase.sh"))
    .build();

let result = bash.exec("ssh supabase.sh").await?;
# Ok(())
# }
```

## Usage

```bash
# Remote command
ssh host.example.com 'uname -a'

# Heredoc
ssh host.example.com <<'EOF'
psql -c 'SELECT version()'
EOF

# Shell session (TUI services like supabase.sh)
ssh supabase.sh

# SCP
scp local.txt host.example.com:/remote/path.txt
scp host.example.com:/remote/file.txt local.txt

# SFTP (heredoc/pipe mode)
sftp host.example.com <<'EOF'
put /tmp/data.csv /var/import/data.csv
get /var/export/report.csv /tmp/report.csv
ls /var/import
EOF
```

## Configuration

```rust,no_run
use bashkit::SshConfig;
use std::time::Duration;

let config = SshConfig::new()
    .allow("*.supabase.co")           // wildcard subdomain
    .allow("bastion.example.com")     // exact host
    .allow_port(2222)                 // additional port (default: 22 only)
    .default_user("deploy")           // when no user@ prefix
    .timeout(Duration::from_secs(30)) // connect + authenticate
    .idle_timeout(Duration::from_secs(120)) // optional: longest silence of a command
    .max_response_bytes(10_000_000)   // max output size
    .max_sessions(5);                 // concurrent session limit
```

A remote command may run and stay quiet until the `exec` deadline
(`ExecutionLimits::timeout`), unless `idle_timeout` ends it earlier. When the
connection closes, the idle timeout fires or a signal kills the command before
it reports an exit status, `ssh` exits 255 with the reason on stderr and keeps
the output received so far. `ssh host` without a command captures the greeting
and ends when the server closes it or after `idle_timeout` (or `timeout`) of
silence.

## Authentication

Tried in order: none (public services) → public key (`-i` flag or `default_private_key()`) → password (`default_password()`).

## Security

- Default-deny host allowlist with glob patterns and port restrictions
- Keys read from VFS only, never host `~/.ssh/`
- Remote paths shell-escaped (TM-SSH-008)
- Response size and session count limits

[spec]: https://github.com/everruns/bashkit/blob/main/knowledge/integrations/ssh-support.md
