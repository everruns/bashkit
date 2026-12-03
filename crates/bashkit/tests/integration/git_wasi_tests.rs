// Upstream git compiled to WASI (`git-wasi` feature), checked against
// the host's git. Each step runs in Bashkit (InMemoryFs) and natively in a
// temp dir with the same identity and dates; transcripts must match byte for
// byte, and the host's `git fsck --strict` must accept what Bashkit wrote.

#![cfg(feature = "git-wasi")]

use bashkit::{Bash, FileSystem, GitConfig};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

const ENV: &[(&str, &str)] = &[
    ("GIT_AUTHOR_NAME", "Ada"),
    ("GIT_AUTHOR_EMAIL", "ada@example.com"),
    ("GIT_COMMITTER_NAME", "Ada"),
    ("GIT_COMMITTER_EMAIL", "ada@example.com"),
    ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
    ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_TEMPLATE_DIR", ""),
    ("HOME", "/nonexistent"),
    ("TZ", "UTC"),
];

fn host_git() -> bool {
    let ok = Command::new("git").arg("--version").output().is_ok();
    if !ok {
        eprintln!("skipping: no host git");
    }
    ok
}

async fn bashkit_run(steps: &[&str]) -> (Vec<String>, Bash) {
    let mut bash = Bash::builder().git(GitConfig::new()).build();
    let mut setup = String::from("mkdir -p /repo && cd /repo");
    for (k, v) in ENV {
        setup.push_str(&format!(" && export {k}='{v}'"));
    }
    bash.exec(&setup).await.expect("setup");
    let mut out = Vec::new();
    for step in steps {
        let r = bash.exec(step).await.expect("exec");
        out.push(format!(
            "$ {step}\n{}{}[{}]\n",
            r.stdout, r.stderr, r.exit_code
        ));
    }
    (out, bash)
}

fn native_run(steps: &[&str], dir: &Path) -> Vec<String> {
    steps
        .iter()
        .map(|step| {
            let o = Command::new("sh")
                .arg("-c")
                .arg(step)
                .current_dir(dir)
                .env_clear()
                .env("PATH", std::env::var("PATH").unwrap_or_default())
                .envs(ENV.iter().copied())
                .output()
                .expect("sh");
            format!(
                "$ {step}\n{}{}[{}]\n",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr),
                o.status.code().unwrap_or(-1)
            )
        })
        .collect()
}

/// Copy a VFS tree to the host, for the host's git to inspect.
async fn export(fs: &Arc<dyn FileSystem>, from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in fs.read_dir(from).await.unwrap() {
        let src = from.join(&entry.name);
        let dst = to.join(&entry.name);
        if entry.metadata.file_type.is_dir() {
            Box::pin(export(fs, &src, &dst)).await;
        } else {
            std::fs::write(&dst, fs.read_file(&src).await.unwrap()).unwrap();
        }
    }
}

async fn differential(steps: &[&str]) {
    differential_in(steps, &["."]).await;
}

/// Run `steps`, then `git fsck --strict` each of `repos` (relative to the work dir).
async fn differential_in(steps: &[&str], repos: &[&str]) {
    if !host_git() {
        return;
    }
    let native_dir = tempfile::tempdir().unwrap();
    let native = native_run(steps, native_dir.path());
    let (ours, bash) = bashkit_run(steps).await;
    if std::env::var_os("GIT_WASI_DUMP").is_some() {
        eprintln!("{}", ours.concat());
    }
    assert_eq!(ours.len(), native.len());
    for (n, o) in native.iter().zip(&ours) {
        assert_eq!(o, n, "bashkit (left) vs host git (right)");
    }
    let copy = tempfile::tempdir().unwrap();
    export(&bash.fs(), Path::new("/repo"), copy.path()).await;
    for repo in repos {
        let fsck = Command::new("git")
            .args(["fsck", "--strict"])
            .current_dir(copy.path().join(repo))
            .output()
            .unwrap();
        assert!(
            fsck.status.success(),
            "fsck {repo}: {}",
            String::from_utf8_lossy(&fsck.stderr)
        );
    }
}

#[tokio::test]
async fn local_commands_match_host_git() {
    differential(&[
        "git init -q -b main",
        "printf 'hello\\nworld\\n' > a.txt && mkdir -p src && printf 'fn main() {}\\n' > src/main.rs",
        "git add a.txt src",
        "git status",
        "git status -s -b",
        "git commit -q -m 'first commit'",
        "git log --stat",
        "printf 'hello\\nthere\\nworld\\n' > a.txt",
        "git diff",
        "git commit -q -am second",
        "git log --oneline --graph",
        "git branch feature && git switch -q feature",
        "printf 'feature\\n' > f.txt && git add f.txt && git commit -q -m 'feature work'",
        "git switch -q main",
        "git merge -q --no-edit feature",
        "git log --format='%h %an %s'",
        "git tag -a v1 -m 'release one'",
        "git describe",
        "git show --stat v1",
        "git mv a.txt b.txt",
        "git rm -q --cached src/main.rs",
        "git status --porcelain",
        "git reset -q --hard",
        "git status -s",
        "git cat-file -p HEAD",
        "git ls-files -s",
        "git rev-parse HEAD HEAD~1 'v1^{tree}'",
        "git log --all --oneline",
        "git grep -n hello",
        "git blame a.txt",
        "git rev-list --count HEAD",
        "git for-each-ref",
        "git config user.name Repo && git config --get user.name",
    ])
    .await;
}

/// git tries an external `git-<cmd>` before aliases and its error; only
/// git's transport services exist in dashed form.
#[tokio::test]
async fn aliases_and_unknown_commands_behave_like_git() {
    let mut bash = Bash::builder().git(GitConfig::new()).build();
    let r = bash
        .exec(
            "git init -q /r && cd /r && git config alias.st 'status --short' \
             && echo x > b.txt && git st",
        )
        .await
        .unwrap();
    assert_eq!(
        (r.exit_code, r.stdout.to_string()),
        (0, "?? b.txt\n".to_string()),
        "{}",
        r.stderr
    );
    let r = bash.exec("cd /r && git frobnicate").await.unwrap();
    assert_eq!(r.exit_code, 1, "{}", r.stderr);
    assert!(
        r.stderr
            .starts_with("git: 'frobnicate' is not a git command. See 'git --help'."),
        "{}",
        r.stderr
    );
}

#[tokio::test]
async fn commands_with_child_processes_match_host_git() {
    differential_in(
        &[
            "git init -q -b main src",
            "printf 'a\\nb\\nc\\n' > src/f.txt && git -C src add f.txt && git -C src commit -q -m base",
            "git -C src switch -q -c topic && printf 'a\\nb\\nc\\nd\\n' > src/f.txt && git -C src commit -q -am 'topic adds d'",
            "git -C src switch -q main && printf 'z\\na\\nb\\nc\\n' > src/f.txt && git -C src commit -q -am 'main adds z'",
            "git -C src merge --no-edit topic",
            "git -C src log --oneline --graph",
            "cat src/f.txt",
            "printf 'dirty\\n' >> src/f.txt && git -C src stash -q && git -C src stash list && git -C src status -s",
            "git -C src stash pop -q && git -C src status -s && git -C src checkout -q -- f.txt",
            "git -C src switch -q -c side HEAD~2 && printf 'side\\n' > src/s.txt && git -C src add s.txt && git -C src commit -q -m side",
            "git -C src rebase -q main && git -C src log --oneline",
            "git -C src cherry-pick topic",
            "git -C src cherry-pick --skip; git -C src switch -q main",
            "git clone -q src dst && git -C dst log --oneline && git -C dst status -sb",
            "printf 'new\\n' > dst/n.txt && git -C dst add n.txt && git -C dst commit -q -m 'from dst'",
            "git -C dst push -q origin HEAD:refs/heads/from-dst && git -C src log --oneline from-dst",
            "git -C src commit -q --allow-empty -m 'upstream moves' && git -C dst fetch -q && git -C dst log --oneline origin/main",
            "git -C dst pull -q --no-rebase --no-edit origin main 2>&1; git -C dst reset -q --hard HEAD~1",
            "git -C dst merge -q --no-edit origin/main && git -C dst log --oneline --graph",
        ],
        &["src", "dst"],
    )
    .await;
}

/// HTTPS remotes: real `git http-backend` behind a loopback server, reached
/// through a test transport; every request still passes Bashkit's HttpClient.
#[cfg(all(feature = "http_client", unix))]
mod http {
    use super::*;
    use bashkit::{
        Credential, HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest,
        NetworkAllowlist,
    };
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::sync::Mutex;

    const BACKEND: &str = "/usr/libexec/git-core/git-http-backend";

    #[derive(Clone, Debug)]
    struct Seen {
        method: String,
        path: String,
        headers: Vec<(String, String)>,
    }

    struct Server {
        addr: SocketAddr,
        root: tempfile::TempDir,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    fn head(raw: &str) -> (String, Vec<(String, String)>) {
        let mut lines = raw.split("\r\n");
        let first = lines.next().unwrap_or_default().to_string();
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        (first, headers)
    }

    fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn cgi(
        root: &Path,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Vec<u8> {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let mut cmd = Command::new(BACKEND);
        cmd.env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_PROJECT_ROOT", root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("REQUEST_METHOD", method)
            .env("PATH_INFO", path)
            .env("QUERY_STRING", query)
            .env("REMOTE_ADDR", "127.0.0.1")
            .env(
                "CONTENT_TYPE",
                header(headers, "content-type").unwrap_or(""),
            )
            .env("CONTENT_LENGTH", body.len().to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(p) = header(headers, "git-protocol") {
            cmd.env("HTTP_GIT_PROTOCOL", p);
        }
        let mut child = cmd.spawn().expect("git http-backend");
        let mut stdin = child.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&body);
        });
        let out = child.wait_with_output().unwrap();
        writer.join().unwrap();
        let split = find(&out.stdout, b"\r\n\r\n")
            .map(|i| (i, 4))
            .expect("CGI headers");
        let cgi_head = String::from_utf8_lossy(&out.stdout[..split.0]).into_owned();
        let status = cgi_head
            .lines()
            .find_map(|l| l.strip_prefix("Status: "))
            .map(|s| s[..3].to_string())
            .unwrap_or_else(|| "200".into());
        let mut reply = format!("HTTP/1.1 {status} X\r\n{cgi_head}\r\n").into_bytes();
        let body = &out.stdout[split.0 + split.1..];
        reply.extend_from_slice(
            format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        );
        reply.extend_from_slice(body);
        reply
    }

    impl Server {
        fn start() -> Option<Self> {
            if !host_git() || !Path::new(BACKEND).exists() {
                eprintln!("skipping: no git http-backend");
                return None;
            }
            let root = tempfile::tempdir().unwrap();
            let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let (r, s) = (root.path().to_path_buf(), seen.clone());
            std::thread::spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let (r, s) = (r.clone(), s.clone());
                    std::thread::spawn(move || {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 16384];
                        let end = loop {
                            if let Some(i) = find(&buf, b"\r\n\r\n") {
                                break i;
                            }
                            let n = stream.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            buf.extend_from_slice(&chunk[..n]);
                        };
                        let (first, headers) = head(&String::from_utf8_lossy(&buf[..end]));
                        let mut parts = first.split(' ');
                        let method = parts.next().unwrap_or_default().to_string();
                        let path = parts.next().unwrap_or_default().to_string();
                        let len: usize = header(&headers, "content-length")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        let mut body = buf[end + 4..].to_vec();
                        while body.len() < len {
                            let n = stream.read(&mut chunk).unwrap_or(0);
                            if n == 0 {
                                break;
                            }
                            body.extend_from_slice(&chunk[..n]);
                        }
                        s.lock().unwrap().push(Seen {
                            method: method.clone(),
                            path: path.clone(),
                            headers: headers.clone(),
                        });
                        let _ = stream.write_all(&cgi(&r, &method, &path, &headers, body));
                    });
                }
            });
            Some(Self { addr, root, seen })
        }

        /// A bare repository with two branches and a tag, built by host git.
        fn repo(&self) -> PathBuf {
            let work = self.root.path().join("work");
            std::fs::create_dir_all(&work).unwrap();
            let g = |args: &[&str]| {
                let o = Command::new("git")
                    .args(args)
                    .current_dir(&work)
                    .envs(ENV.iter().copied())
                    .output()
                    .unwrap();
                assert!(
                    o.status.success(),
                    "{args:?}: {}",
                    String::from_utf8_lossy(&o.stderr)
                );
            };
            g(&["init", "-q", "-b", "main"]);
            std::fs::write(work.join("a.txt"), "one\n").unwrap();
            g(&["add", "."]);
            g(&["commit", "-q", "-m", "first"]);
            std::fs::write(work.join("a.txt"), "one\ntwo\n").unwrap();
            g(&["commit", "-q", "-am", "second"]);
            g(&["tag", "-a", "v1", "-m", "release"]);
            g(&["branch", "feature"]);
            let bare = self.root.path().join("repo.git");
            g(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
            let o = Command::new("git")
                .args(["config", "http.receivepack", "true"])
                .current_dir(&bare)
                .output()
                .unwrap();
            assert!(o.status.success());
            bare
        }
    }

    struct Loopback(SocketAddr);

    #[async_trait::async_trait]
    impl HttpTransport for Loopback {
        async fn execute(
            &self,
            req: HttpTransportRequest,
        ) -> Result<HttpResponse, HttpTransportError> {
            let addr = self.0;
            tokio::task::spawn_blocking(move || {
                let rest = req
                    .url
                    .strip_prefix("https://git.test")
                    .ok_or_else(|| HttpTransportError::Denied(req.url.clone()))?;
                let mut s = TcpStream::connect(addr)
                    .map_err(|e| HttpTransportError::Transport(e.to_string()))?;
                let body = req.body.clone().unwrap_or_default();
                let mut h = format!(
                    "{} {rest} HTTP/1.1\r\nHost: git.test\r\n",
                    req.method.as_str()
                );
                for (k, v) in &req.headers {
                    h.push_str(&format!("{k}: {v}\r\n"));
                }
                h.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                s.write_all(h.as_bytes())
                    .and_then(|_| s.write_all(&body))
                    .map_err(|e| HttpTransportError::Transport(e.to_string()))?;
                let mut raw = Vec::new();
                s.read_to_end(&mut raw)
                    .map_err(|e| HttpTransportError::Transport(e.to_string()))?;
                let end = find(&raw, b"\r\n\r\n")
                    .ok_or_else(|| HttpTransportError::Transport("bad reply".into()))?;
                let (first, headers) = head(&String::from_utf8_lossy(&raw[..end]));
                let status = first
                    .split(' ')
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(500);
                let headers = headers
                    .into_iter()
                    .filter(|(k, _)| !k.eq_ignore_ascii_case("content-length"))
                    .collect();
                Ok(HttpResponse {
                    status,
                    headers,
                    body: raw[end + 4..].to_vec(),
                })
            })
            .await
            .map_err(|e| HttpTransportError::Transport(e.to_string()))?
        }
    }

    fn bash(server: &Server, allow: bool) -> Bash {
        bash_with(
            server,
            allow,
            GitConfig::new()
                .author("Test User", "test@example.com")
                .allow_remote("https://git.test"),
        )
    }

    fn bash_with(server: &Server, allow: bool, git: GitConfig) -> Bash {
        let net = if allow {
            NetworkAllowlist::new().allow("https://git.test")
        } else {
            NetworkAllowlist::new()
        };
        Bash::builder()
            .git(git)
            .network(net.block_private_ips(false))
            .http_transport(Arc::new(Loopback(server.addr)))
            .credential("https://git.test", Credential::bearer("s3cret-token"))
            .build()
    }

    async fn ok(bash: &mut Bash, script: &str) -> String {
        let r = bash.exec(script).await.unwrap();
        assert_eq!(
            r.exit_code, 0,
            "{script}\nstdout: {}\nstderr: {}",
            r.stdout, r.stderr
        );
        r.stdout.to_string()
    }

    fn host(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).into_owned()
    }

    #[tokio::test]
    async fn clone_fetch_push_over_https_match_the_server() {
        let Some(server) = Server::start() else {
            return;
        };
        let bare = server.repo();
        let mut bash = bash(&server, true);
        ok(&mut bash, "git clone -q https://git.test/repo.git /c").await;
        assert_eq!(
            ok(
                &mut bash,
                "cd /c && git log --format='%H %s' --all && git status -sb"
            )
            .await,
            format!(
                "{}## main...origin/main\n",
                host(&bare, &["log", "--format=%H %s", "--all"])
            )
        );
        let remote = ok(&mut bash, "git ls-remote https://git.test/repo.git").await;
        assert_eq!(
            remote,
            host(&bare, &["show-ref", "--head", "-d"])
                .lines()
                .map(|l| l.replacen(' ', "\t", 1) + "\n")
                .collect::<String>()
        );

        // A commit pushed to the server, fetched and fast-forwarded.
        let work = server.root.path().join("work");
        let g = |args: &[&str]| host(&work, args);
        std::fs::write(work.join("b.txt"), "server\n").unwrap();
        g(&["add", "b.txt"]);
        let _ = Command::new("git")
            .args(["commit", "-q", "-m", "on server"])
            .current_dir(&work)
            .envs(ENV.iter().copied())
            .output();
        g(&["push", "-q", bare.to_str().unwrap(), "main"]);
        ok(&mut bash, "cd /c && git pull -q --ff-only").await;
        assert_eq!(
            ok(&mut bash, "cd /c && git rev-parse HEAD").await,
            host(&bare, &["rev-parse", "main"])
        );

        // Push a new commit and a new branch, then delete a branch.
        ok(&mut bash, "cd /c && echo mine > m.txt && git add m.txt && git commit -q -m mine && git push -q origin main").await;
        assert_eq!(
            ok(&mut bash, "cd /c && git rev-parse HEAD").await,
            host(&bare, &["rev-parse", "main"])
        );
        ok(&mut bash, "cd /c && git push -q origin main:refs/heads/copy && git push -q origin --delete feature").await;
        assert_eq!(
            host(&bare, &["for-each-ref", "--format=%(refname)"]),
            "refs/heads/copy\nrefs/heads/main\nrefs/tags/v1\n"
        );
        host(&bare, &["fsck", "--strict"]);

        // Shallow clone.
        ok(
            &mut bash,
            "git clone -q --depth 1 https://git.test/repo.git /s",
        )
        .await;
        assert_eq!(
            ok(
                &mut bash,
                "cd /s && git rev-list --count HEAD && cat .git/shallow"
            )
            .await,
            format!("1\n{}", host(&bare, &["rev-parse", "main"]))
        );

        let copy = tempfile::tempdir().unwrap();
        export(&bash.fs(), Path::new("/c"), copy.path()).await;
        host(copy.path(), &["fsck", "--strict"]);

        // The credential reached the server and never the repository.
        let seen = server.seen.lock().unwrap().clone();
        assert!(
            seen.iter()
                .all(|s| header(&s.headers, "authorization") == Some("Bearer s3cret-token"))
        );
        assert!(
            seen.iter()
                .any(|s| s.method == "POST" && s.path.ends_with("/git-receive-pack"))
        );
        assert_eq!(header(&seen[0].headers, "git-protocol"), Some("version=2"));
        let config = String::from_utf8(
            bash.fs()
                .read_file(Path::new("/c/.git/config"))
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!config.contains("s3cret"));
    }

    #[tokio::test]
    async fn network_allowlist_denies_the_remote() {
        let Some(server) = Server::start() else {
            return;
        };
        server.repo();
        let mut bash = bash(&server, false);
        let r = bash
            .exec("git clone https://git.test/repo.git /c")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 128, "{}", r.stderr);
        assert!(
            r.stderr
                .contains("fatal: unable to access 'https://git.test/repo.git'"),
            "{}",
            r.stderr
        );
        assert!(server.seen.lock().unwrap().is_empty());
        assert!(bash.exec("test -e /c").await.unwrap().exit_code != 0);
    }

    /// The network allows the host, but `GitConfig` does not allow the remote.
    #[tokio::test]
    async fn git_remote_allowlist_denies_the_remote() {
        let Some(server) = Server::start() else {
            return;
        };
        server.repo();
        let config = GitConfig::new().allow_remote("https://git.test/other.git");
        let mut bash = bash_with(&server, true, config);
        let r = bash
            .exec("git clone https://git.test/repo.git /c")
            .await
            .unwrap();
        assert_eq!(r.exit_code, 128, "{}", r.stderr);
        assert!(r.stderr.contains("not in allowlist"), "{}", r.stderr);
        assert!(server.seen.lock().unwrap().is_empty());
    }
}
