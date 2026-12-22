//! Integration tests for SSH builtins (ssh, scp, sftp).
//!
//! Uses a mock SshHandler so these tests run without network access.

#[cfg(feature = "ssh")]
mod ssh_builtin_tests {
    use async_trait::async_trait;
    use bashkit::{Bash, SshConfig, SshHandler, SshOutput, SshTarget};

    struct RecordingHandler;

    #[async_trait]
    impl SshHandler for RecordingHandler {
        async fn exec(&self, target: &SshTarget, command: &str) -> Result<SshOutput, String> {
            Ok(SshOutput {
                stdout: format!(
                    "user={} host={} cmd={}\n",
                    target.user, target.host, command
                ),
                stderr: String::new(),
                exit_code: 0,
            })
        }

        async fn shell(&self, target: &SshTarget) -> Result<SshOutput, String> {
            Ok(SshOutput {
                stdout: format!("shell user={} host={}\n", target.user, target.host),
                stderr: String::new(),
                exit_code: 0,
            })
        }

        async fn upload(
            &self,
            _target: &SshTarget,
            remote_path: &str,
            content: &[u8],
            _mode: u32,
        ) -> Result<(), String> {
            if remote_path == "/fail" {
                return Err("permission denied".to_string());
            }
            assert!(!content.is_empty());
            Ok(())
        }

        async fn download(
            &self,
            _target: &SshTarget,
            remote_path: &str,
        ) -> Result<Vec<u8>, String> {
            if remote_path == "/missing" {
                return Err("no such file".to_string());
            }
            Ok(format!("content of {remote_path}\n").into_bytes())
        }
    }

    fn bash() -> Bash {
        Bash::builder()
            .ssh(
                SshConfig::new()
                    .allow("host.example.com")
                    .allow("*.allowed.co")
                    .default_user("testuser")
                    .strict_host_key_checking(false),
            )
            .ssh_handler(Box::new(RecordingHandler))
            .build()
    }

    #[tokio::test]
    async fn strict_policy_requires_handler_support_for_every_operation() {
        let mut b = Bash::builder()
            .ssh(SshConfig::new().allow("host.example.com"))
            .ssh_handler(Box::new(RecordingHandler))
            .build();
        b.exec("echo local > /tmp/local.txt").await.unwrap();

        for command in [
            "ssh host.example.com true",
            "ssh host.example.com",
            "scp /tmp/local.txt host.example.com:/remote.txt",
            "scp host.example.com:/remote.txt /tmp/downloaded.txt",
            "sftp host.example.com <<'EOF'\nput /tmp/local.txt /remote.txt\nEOF",
            "sftp host.example.com <<'EOF'\nget /remote.txt /tmp/downloaded.txt\nEOF",
            "sftp host.example.com <<'EOF'\nls /\nEOF",
        ] {
            let result = b.exec(command).await.unwrap();
            assert_ne!(result.exit_code, 0, "{command}");
            assert!(
                result
                    .stderr
                    .contains("custom handler does not support strict host-key verification"),
                "{command}: {}",
                result.stderr
            );
        }
    }

    // ── SSH ──

    #[tokio::test]
    async fn ssh_basic_command() {
        let mut b = bash();
        let r = b.exec("ssh host.example.com ls -la").await.unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("cmd=ls -la"));
        assert!(r.stdout.contains("user=testuser"));
    }

    #[tokio::test]
    async fn ssh_with_user() {
        let mut b = bash();
        let r = b.exec("ssh deploy@host.example.com whoami").await.unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("user=deploy"));
    }

    #[tokio::test]
    async fn ssh_no_command_opens_shell() {
        let mut b = bash();
        let r = b.exec("ssh host.example.com").await.unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(
            r.stdout
                .contains("shell user=testuser host=host.example.com")
        );
    }

    #[tokio::test]
    async fn ssh_heredoc() {
        let mut b = bash();
        let r = b
            .exec("ssh host.example.com <<'EOF'\necho hello\nEOF")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("cmd=echo hello"));
    }

    #[tokio::test]
    async fn ssh_blocked_host() {
        let mut b = bash();
        let r = b.exec("ssh evil.com 'id'").await.unwrap();
        assert_ne!(r.exit_code, 0);
        assert!(r.stderr.contains("not in allowlist"));
    }

    #[tokio::test]
    async fn ssh_wildcard_host() {
        let mut b = bash();
        let r = b.exec("ssh db.allowed.co uname").await.unwrap();
        assert_eq!(r.exit_code, 0);
        assert!(r.stdout.contains("host=db.allowed.co"));
    }

    #[tokio::test]
    async fn ssh_no_host() {
        let mut b = bash();
        let r = b.exec("ssh").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn ssh_port_flag() {
        let mut b = Bash::builder()
            .ssh(
                SshConfig::new()
                    .allow("host.example.com")
                    .allow_port(22)
                    .allow_port(2222)
                    .default_user("u")
                    .strict_host_key_checking(false),
            )
            .ssh_handler(Box::new(RecordingHandler))
            .build();
        let r = b.exec("ssh host.example.com echo ok").await.unwrap();
        assert_eq!(r.exit_code, 0);
        let r = b
            .exec("ssh -p 2222 host.example.com echo ok")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        let r = b
            .exec("ssh -p 3333 host.example.com echo ok")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn ssh_port_flag_missing_arg() {
        let mut b = bash();
        let r = b.exec("ssh -p").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn ssh_pipe_output() {
        let mut b = bash();
        let r = b
            .exec("ssh host.example.com echo hello | tr h H")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
    }

    // ── SCP ──

    #[tokio::test]
    async fn scp_upload() {
        let mut b = bash();
        b.exec("echo 'data' > /tmp/local.txt").await.unwrap();
        let r = b
            .exec("scp /tmp/local.txt host.example.com:/remote/path.txt")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn scp_download() {
        let mut b = bash();
        let r = b
            .exec("scp host.example.com:/etc/config.txt /tmp/downloaded.txt")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        let cat = b.exec("cat /tmp/downloaded.txt").await.unwrap();
        assert!(cat.stdout.contains("content of /etc/config.txt"));
    }

    #[tokio::test]
    async fn scp_download_missing() {
        let mut b = bash();
        let r = b
            .exec("scp host.example.com:/missing /tmp/out.txt")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn scp_no_remote() {
        let mut b = bash();
        let r = b.exec("scp file1 file2").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn scp_too_few_args() {
        let mut b = bash();
        let r = b.exec("scp file1").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn scp_blocked_host() {
        let mut b = bash();
        b.exec("echo x > /tmp/f.txt").await.unwrap();
        let r = b.exec("scp /tmp/f.txt evil.com:/tmp/f.txt").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    // ── SFTP ──

    #[tokio::test]
    async fn sftp_put() {
        let mut b = bash();
        b.exec("echo 'data' > /tmp/upload.txt").await.unwrap();
        let r = b
            .exec("sftp host.example.com <<'EOF'\nput /tmp/upload.txt /remote/upload.txt\nEOF")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn sftp_get() {
        let mut b = bash();
        let r = b
            .exec("sftp host.example.com <<'EOF'\nget /remote/data.txt /tmp/fetched.txt\nEOF")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        let cat = b.exec("cat /tmp/fetched.txt").await.unwrap();
        assert!(cat.stdout.contains("content of /remote/data.txt"));
    }

    #[tokio::test]
    async fn sftp_ls() {
        let mut b = bash();
        let r = b
            .exec("sftp host.example.com <<'EOF'\nls /var\nEOF")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 0);
        // Path is shell-escaped (TM-SSH-008)
        assert!(
            r.stdout.contains("cmd=ls -la"),
            "expected ls command in output, got: {}",
            r.stdout
        );
    }

    #[tokio::test]
    async fn sftp_unsupported_command() {
        let mut b = bash();
        let r = b
            .exec("sftp host.example.com <<'EOF'\nrm /tmp/x\nEOF")
            .await
            .unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn sftp_no_stdin() {
        let mut b = bash();
        let r = b.exec("sftp host.example.com").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    // ── Not configured ──

    #[tokio::test]
    async fn ssh_not_configured() {
        let mut b = Bash::new();
        let r = b.exec("ssh host.example.com ls").await.unwrap();
        assert_ne!(r.exit_code, 0);
        assert!(r.stderr.contains("not configured"));
    }

    #[tokio::test]
    async fn scp_not_configured() {
        let mut b = Bash::new();
        let r = b.exec("scp file host.example.com:/path").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }

    #[tokio::test]
    async fn sftp_not_configured() {
        let mut b = Bash::new();
        let r = b.exec("sftp host.example.com").await.unwrap();
        assert_ne!(r.exit_code, 0);
    }
}

/// The default russh transport against an in-process SSH server.
#[cfg(feature = "ssh")]
mod russh_transport {
    use bashkit::{Bash, ExecResult, ExecutionLimits, SshConfig};
    use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
    use russh::server::{Auth, ChannelOpenHandle, Handle, Handler, Msg, Session};
    use russh::{Channel, ChannelId, Sig};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const QUIET: Duration = Duration::from_millis(900);

    /// Runs the "command" named by the exec request; the user name picks how a
    /// login shell behaves.
    #[derive(Default)]
    struct Server {
        user: String,
    }

    async fn finish(handle: &Handle, channel: ChannelId, status: Option<u32>) {
        if let Some(status) = status {
            let _ = handle.exit_status_request(channel, status).await;
        }
        let _ = handle.eof(channel).await;
        let _ = handle.close(channel).await;
    }

    impl Handler for Server {
        type Error = russh::Error;

        async fn auth_none(&mut self, user: &str) -> Result<Auth, russh::Error> {
            self.user = user.to_string();
            Ok(Auth::Accept)
        }

        async fn channel_open_session(
            &mut self,
            _channel: Channel<Msg>,
            reply: ChannelOpenHandle,
            _session: &mut Session,
        ) -> Result<(), russh::Error> {
            reply.accept().await;
            Ok(())
        }

        async fn exec_request(
            &mut self,
            channel: ChannelId,
            data: &[u8],
            session: &mut Session,
        ) -> Result<(), russh::Error> {
            session.channel_success(channel)?;
            let handle = session.handle();
            let command = String::from_utf8_lossy(data).into_owned();
            tokio::spawn(async move {
                match command.as_str() {
                    "quiet" => {
                        tokio::time::sleep(QUIET).await;
                        let _ = handle.data(channel, b"deployed\n".to_vec()).await;
                        finish(&handle, channel, Some(3)).await;
                    }
                    "drop" => {
                        let _ = handle.data(channel, b"partial\n".to_vec()).await;
                        finish(&handle, channel, None).await;
                    }
                    "killed" => {
                        let _ = handle
                            .exit_signal_request(
                                channel,
                                Sig::KILL,
                                false,
                                String::new(),
                                String::new(),
                            )
                            .await;
                        finish(&handle, channel, None).await;
                    }
                    _ => finish(&handle, channel, Some(0)).await,
                }
            });
            Ok(())
        }

        async fn shell_request(
            &mut self,
            channel: ChannelId,
            session: &mut Session,
        ) -> Result<(), russh::Error> {
            session.channel_success(channel)?;
            match self.user.as_str() {
                "closing" => session.close(channel)?,
                "vanishing" => return Err(russh::Error::Disconnect),
                "mute" => {}
                _ => session.data(channel, b"welcome\n".to_vec())?,
            }
            Ok(())
        }
    }

    async fn serve() -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let key = PrivateKey::from(Ed25519Keypair::from_seed(&[7; 32]));
        let config = Arc::new(russh::server::Config {
            keys: vec![key],
            ..Default::default()
        });
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let config = config.clone();
                tokio::spawn(async move {
                    let server = Server::default();
                    if let Ok(session) = russh::server::run_stream(config, stream, server).await {
                        let _ = session.await;
                    }
                });
            }
        });
        port
    }

    fn shell(port: u16, config: SshConfig) -> Bash {
        Bash::builder()
            .limits(ExecutionLimits::new().timeout(Duration::from_secs(20)))
            .ssh(
                config
                    .allow("127.0.0.1")
                    .allow_port(port)
                    .strict_host_key_checking(false),
            )
            .build()
    }

    async fn ssh(port: u16, command: &str, config: SshConfig) -> ExecResult {
        let mut bash = shell(port, config);
        bash.exec(&format!("ssh -p {port} u@127.0.0.1 {command}"))
            .await
            .unwrap()
    }

    /// The connection timeout used to drop a command that stayed quiet for
    /// that long and report exit 0 with no output.
    #[tokio::test]
    async fn a_quiet_command_outlives_the_connection_timeout() {
        let port = serve().await;
        let config = SshConfig::new().timeout(QUIET / 2);
        let out = ssh(port, "quiet", config).await;
        assert_eq!(out.stdout, "deployed\n", "{}", out.stderr);
        assert_eq!(out.exit_code, 3);
    }

    #[tokio::test]
    async fn the_idle_timeout_is_an_error() {
        let port = serve().await;
        let config = SshConfig::new().idle_timeout(QUIET / 4);
        let out = ssh(port, "quiet", config).await;
        assert_eq!(out.exit_code, 255);
        assert!(out.stderr.contains("no output"), "{}", out.stderr);
    }

    #[tokio::test]
    async fn a_missing_exit_status_is_an_error_and_keeps_output() {
        let port = serve().await;
        let out = ssh(port, "drop", SshConfig::new()).await;
        assert_eq!((out.exit_code, &*out.stdout), (255, "partial\n"));
        assert!(out.stderr.contains("exit status"), "{}", out.stderr);

        let out = ssh(port, "killed", SshConfig::new()).await;
        assert_eq!(out.exit_code, 255);
        assert!(out.stderr.contains("signal"), "{}", out.stderr);
    }

    /// `ssh host` prints the greeting of a shell that then waits for input.
    #[tokio::test]
    async fn a_greeting_shell_ends_after_the_connection_timeout() {
        let port = serve().await;
        let config = SshConfig::new().timeout(Duration::from_millis(500));
        let out = ssh(port, "", config).await;
        assert_eq!(out.stdout, "welcome\n", "{}", out.stderr);
        assert_eq!(out.exit_code, 0);
    }

    /// A TUI service may close a shell it cannot serve without a word; that is
    /// not an error, but a lost connection or endless silence is.
    #[tokio::test]
    async fn a_silent_shell_succeeds_only_when_the_server_closes_it() {
        let port = serve().await;
        for (user, exit_code) in [("closing", 0), ("vanishing", 255), ("mute", 255)] {
            let config = SshConfig::new().timeout(Duration::from_millis(500));
            let mut bash = shell(port, config);
            let out = bash
                .exec(&format!("ssh -p {port} {user}@127.0.0.1"))
                .await
                .unwrap();
            assert_eq!(out.exit_code, exit_code, "{user}: {}", out.stderr);
        }
    }

    #[tokio::test]
    async fn a_silent_server_hits_the_connection_timeout() {
        // Accepts TCP, never speaks SSH.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let started = Instant::now();
        let config = SshConfig::new().timeout(Duration::from_millis(200));
        let out = ssh(port, "true", config).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_ne!(out.exit_code, 0);
        assert!(
            out.stderr.contains("connection timed out"),
            "{}",
            out.stderr
        );
        drop(listener);
    }
}
