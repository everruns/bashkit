//! Clone, fetch and push over HTTP with upstream's own server at the other
//! end: `git http-backend`, called for each request without a socket.
//!
//! What we push is checked by git itself (`fsck --strict`), and what it
//! commits has to arrive here. Uses the `git` in `PATH`.

#![cfg(feature = "http_client")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use bashkit::{
    Bash, ExecResult, HttpResponse, HttpTransport, HttpTransportError, HttpTransportRequest,
    NetworkAllowlist,
};

/// `https://git.test/`: the repositories of a directory.
struct Server {
    root: PathBuf,
    /// `user:password` that every request has to bring.
    login: Option<&'static str>,
    seen: Mutex<Vec<String>>,
    bodies: Mutex<Vec<Vec<u8>>>,
}

#[async_trait::async_trait]
impl HttpTransport for Server {
    async fn execute(
        &self,
        request: HttpTransportRequest,
    ) -> Result<HttpResponse, HttpTransportError> {
        let method = format!("{:?}", request.method).to_uppercase();
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|h| h.0.eq_ignore_ascii_case(name))
                .map(|h| h.1.clone())
                .unwrap_or_default()
        };
        self.seen
            .lock()
            .unwrap()
            .push(format!("{} {}", method, request.url));
        let answer = |status, headers: &[(&str, &str)], body: &[u8]| {
            Ok(HttpResponse {
                status,
                headers: headers
                    .iter()
                    .map(|h| (h.0.to_string(), h.1.to_string()))
                    .collect(),
                body: body.to_vec(),
            })
        };
        let rest = request
            .url
            .strip_prefix("https://git.test")
            .expect("only this host is allowed");
        if let Some(moved) = rest.strip_prefix("/old/") {
            return answer(
                301,
                &[("location", &format!("https://git.test/{moved}"))],
                b"",
            );
        }
        if let Some(moved) = rest.strip_prefix("/away/") {
            return answer(
                302,
                &[("location", &format!("https://elsewhere.test/{moved}"))],
                b"",
            );
        }
        if let Some(login) = self.login {
            use base64::Engine;
            let want = format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(login)
            );
            if header("authorization") != want {
                return answer(401, &[("www-authenticate", "Basic realm=\"test\"")], b"no");
            }
        }
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let body = request.body.clone().unwrap_or_default();
        self.bodies.lock().unwrap().push(body.clone());
        let mut child = Command::new("git")
            .arg("http-backend")
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("GIT_PROJECT_ROOT", &self.root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("HOME", &self.root)
            .env("PATH_INFO", path)
            .env("QUERY_STRING", query)
            .env("REQUEST_METHOD", &method)
            .env("CONTENT_TYPE", header("content-type"))
            .env("CONTENT_LENGTH", body.len().to_string())
            .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
            .env("GIT_PROTOCOL", header("git-protocol"))
            .env("REMOTE_USER", "tester")
            .env("REMOTE_ADDR", "127.0.0.1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git http-backend");
        let mut stdin = child.stdin.take().unwrap();
        let feed = std::thread::spawn(move || {
            let _ = std::io::Write::write_all(&mut stdin, &body);
        });
        let out = child.wait_with_output().unwrap();
        feed.join().unwrap();
        let at = out
            .stdout
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .unwrap_or_else(|| {
                panic!("no headers: {}", String::from_utf8_lossy(&out.stderr));
            });
        let mut status = 200;
        let mut headers = Vec::new();
        for line in String::from_utf8_lossy(&out.stdout[..at]).lines() {
            let (name, value) = line.split_once(": ").unwrap();
            if name == "Status" {
                status = value[..3].parse().unwrap();
            }
            headers.push((name.to_string(), value.to_string()));
        }
        Ok(HttpResponse {
            status,
            headers,
            body: out.stdout[at + 4..].to_vec(),
        })
    }
}

struct World {
    dir: tempfile::TempDir,
    server: Arc<Server>,
}

impl World {
    /// A server with `up.git`, which has a few commits, a branch and a tag.
    fn new(login: Option<&'static str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("srv");
        std::fs::create_dir(&root).unwrap();
        let world = Self {
            server: Arc::new(Server {
                root,
                login,
                seen: Mutex::default(),
                bodies: Mutex::default(),
            }),
            dir,
        };
        world.real(
            "git init -q -b main work; cd work
             mkdir src; for i in 1 2 3; do echo line $i >> src/a.txt; seq $i 400 > nums; git add .; git commit -qm \"commit $i\"; done
             ln -s src/a.txt link; printf '#!/bin/sh\necho hi\n' > run.sh; chmod +x run.sh; printf '\\000\\001\\377' > bin
             git add .; git commit -qm more; git tag -a v1 -m 'version 1'; git branch side HEAD~2; cd ..
             git clone -q --bare work srv/up.git; git -C srv/up.git config http.receivepack true",
        );
        world
    }

    /// Run a script with git itself, on the host.
    fn real(&self, script: &str) -> String {
        let out = Command::new("bash")
            .args(["-ec", script])
            .current_dir(self.dir.path())
            .env("HOME", self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs([
                ("GIT_AUTHOR_NAME", "Real"),
                ("GIT_AUTHOR_EMAIL", "real@example.com"),
            ])
            .envs([
                ("GIT_COMMITTER_NAME", "Real"),
                ("GIT_COMMITTER_EMAIL", "real@example.com"),
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{script}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    fn shell(&self) -> Bash {
        Bash::builder()
            .command("git", bashkit_git::Git::new())
            .network(
                NetworkAllowlist::new()
                    .allow("https://git.test")
                    .block_private_ips(false),
            )
            .http_transport(self.server.clone())
            .env("GIT_AUTHOR_NAME", "Ours")
            .env("GIT_AUTHOR_EMAIL", "ours@example.com")
            .env("GIT_COMMITTER_NAME", "Ours")
            .env("GIT_COMMITTER_EMAIL", "ours@example.com")
            .build()
    }
}

async fn run(bash: &mut Bash, script: &str) -> ExecResult {
    bash.exec(script).await.unwrap()
}

/// Run a script that has to work. Gives what it printed.
async fn ok(bash: &mut Bash, script: &str) -> String {
    let done = run(bash, &format!("set -e\n{script}")).await;
    assert_eq!(
        done.exit_code, 0,
        "{script}\n{}{}",
        done.stdout, done.stderr
    );
    done.stdout.to_string()
}

#[tokio::test]
async fn clone_commit_push_and_back() {
    let world = World::new(None);
    let mut bash = world.shell();
    ok(
        &mut bash,
        "cd /tmp; git clone https://git.test/up.git r; cd r",
    )
    .await;
    let ours = ok(
        &mut bash,
        "cd /tmp/r; git log --format='%H %T %s' --all; git show-ref; git status --short; git fsck",
    )
    .await;
    let real = world.real("git clone -q srv/up.git r; cd r; git log --format='%H %T %s' --all; git show-ref; git status --short; git fsck");
    assert_eq!(ours, real);

    // Our commits, a branch, a tag, a deletion.
    ok(
        &mut bash,
        "cd /tmp/r; echo ours > new.txt; mkdir -p deep/er; seq 1 5000 > deep/er/many; git add .; git commit -qm 'from bashkit'
         git push; git tag -a v2 -m two; git push origin v2 HEAD:refs/heads/feature :side",
    )
    .await;
    world.real("git -C srv/up.git fsck --strict");
    assert_eq!(
        world.real("git -C srv/up.git for-each-ref --format='%(refname) %(objecttype)'"),
        "refs/heads/feature commit\nrefs/heads/main commit\nrefs/tags/v1 tag\nrefs/tags/v2 tag\n"
    );
    assert_eq!(world.real("git -C srv/up.git log -1 --format='%an %s' main; git -C srv/up.git show main:deep/er/many | tail -1"), "Ours from bashkit\n5000\n");

    // Theirs, and a merge here.
    world.real("cd r; git pull -q; echo theirs > theirs.txt; git add .; git commit -qm theirs; git push -q");
    let text = ok(&mut bash, "cd /tmp/r; echo more >> new.txt; git commit -qam mine; git push || echo refused; git pull --no-rebase --no-edit -q; git push -q; git log --format=%s -4; cat theirs.txt").await;
    assert!(
        text.starts_with("refused\n") && text.ends_with("theirs\n"),
        "{text}"
    );
    world.real(
        "git -C srv/up.git fsck --strict; cd r; git pull -q; git log -1 --format=%p | grep -q ' '",
    );
}

/// Two people on one branch, ours in the shell and git itself on the host.
/// `verifiers/git/roundtrip.py` does the same on a server in the internet.
#[tokio::test]
async fn merge_rebase_and_conflicts_with_a_colleague() {
    let world = World::new(None);
    let mut bash = world.shell();
    ok(
        &mut bash,
        "cd /tmp; git clone -q https://git.test/up.git r; cd r; git checkout -q -b work; seq 40 > a; git add a; git commit -qm start; git push -q -u origin work",
    )
    .await;
    world.real("git clone -q -b work srv/up.git r");
    // What we made of two parents, git makes of them too.
    let alike = |world: &World| {
        world.real("cd srv/up.git; git fsck --strict; test $(git merge-tree --write-tree work^1 work^2) = $(git rev-parse work^{tree}); cd ../../r; git pull -q --ff-only")
    };

    // A merge of changes to one file.
    world.real("cd r; sed -i 's/^5$/theirs/' a; git commit -qam theirs; git push -q");
    let text = ok(&mut bash, "cd /tmp/r; sed -i 's/^30$/ours/' a; git commit -qam ours; git push 2>&1 | grep 'rejected]'; git pull -q --no-rebase --no-edit >/dev/null; sed -n '5p;30p' a; git push -q").await;
    assert_eq!(
        text,
        " ! [rejected]        work -> work (fetch first)\ntheirs\nours\n"
    );
    alike(&world);

    // Our commits on top of theirs.
    world.real("cd r; echo b > b; git add b; git commit -qm b; git push -q");
    let text = ok(&mut bash, "cd /tmp/r; echo c > c; git add c; git commit -qm c; echo d > d; git add d; git commit -qm d; git pull -q --rebase; git push -q; git log --format=%s -3").await;
    assert_eq!(text, "d\nc\nb\n");
    world.real("git -C srv/up.git fsck --strict; cd r; git pull -q --ff-only");

    // A conflict in a merge, and one in a rebase.
    world.real("cd r; sed -i 's/^20$/theirs/' a; git commit -qam 'their 20'; git push -q");
    let text = ok(&mut bash, "cd /tmp/r; sed -i 's/^20$/ours/' a; git commit -qam 'our 20'; git pull --no-rebase --no-edit && exit 1; git status --short; sed -n '20,24p' a
         sed -i '/^<<<<<<<\\|^=======\\|^>>>>>>>\\|^theirs$/d' a; git add a; git commit -q --no-edit; git push -q").await;
    assert!(
        text.contains("CONFLICT (content): Merge conflict in a\n")
            && text.contains("UU a\n<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> "),
        "{text}"
    );
    world.real("git -C srv/up.git fsck --strict; cd r; git pull -q --ff-only");
    let text = ok(&mut bash, "cd /tmp/r; git checkout -q -b topic HEAD^1; echo t > t; git add t; git commit -qm 'topic 1'; sed -i 's/^ours$/topic/' a; git commit -qam 'topic 2'
         git checkout -q work; sed -i 's/^ours$/again/' a; git commit -qam again; git checkout -q topic
         git rebase -q work >/dev/null && exit 1; git status --short; git checkout --theirs a; git add a; GIT_EDITOR=true git rebase --continue >/dev/null
         git checkout -q work; git merge -q --no-ff -m 'merge topic' topic; git push -q; git log --format=%s -4 --first-parent; git log --format=%s work^1..topic").await;
    assert!(
        text.starts_with("UU a\n") && text.contains("merge topic\nagain\n"),
        "{text}"
    );
    assert!(text.ends_with("topic 2\ntopic 1\n"), "{text}");
    alike(&world);

    // Rewritten, but never over what a colleague pushed meanwhile.
    let text = ok(&mut bash, "cd /tmp/r; git revert --no-edit -m 1 HEAD >/dev/null; git cherry-pick topic~1 >/dev/null; git push -q; git commit -q --amend -m picked; git push 2>&1 | grep 'rejected]'; git push -q --force-with-lease; git log --format=%s -1 origin/work").await;
    assert_eq!(
        text,
        " ! [rejected]        work -> work (non-fast-forward)\npicked\n"
    );
    world.real("git -C srv/up.git fsck --strict; cd r; git fetch -q; git reset -q --hard origin/work; echo last > last; git add last; git commit -qm last; git push -q");
    let text = ok(&mut bash, "cd /tmp/r; git commit -q --amend -m mine; git push --force-with-lease 2>&1 | grep 'rejected]'; git fetch -q; git reset -q --hard @{u}; git log --graph --format='%H %P %s'").await;
    let graph = world.real("cd r; git log --graph --format='%H %P %s'");
    assert_eq!(
        text,
        format!(" ! [rejected]        work -> work (stale info)\n{graph}")
    );
    ok(
        &mut bash,
        "cd /tmp/r; git checkout -q main; git push -q origin :work; git branch -r | grep -v work",
    )
    .await;
    assert!(!world.real("git -C srv/up.git branch").contains("work"));
}

#[tokio::test]
async fn push_from_a_shallow_clone() {
    let world = World::new(None);
    let mut bash = world.shell();
    ok(&mut bash, "cd /tmp; git clone -q --depth 1 https://git.test/up.git s; cd s; echo s > s; git add s; git commit -qm shallow; git push -q").await;
    world.real("cd srv/up.git; git fsck --strict; test $(git rev-list --count main) = 5");
    // Servers differ in what they accept, so the lines are those of git itself.
    let bodies = world.server.bodies.lock().unwrap();
    let sent = bodies.iter().find(|b| b.starts_with(b"0035shallow "));
    assert_eq!(sent.expect("a push with a shallow line")[52], b'\n');
}

#[tokio::test]
async fn shallow_clone_and_deepen() {
    let world = World::new(None);
    let mut bash = world.shell();
    let ours = ok(
        &mut bash,
        "cd /tmp; git clone -q --depth 1 https://git.test/up.git s; cd s; git log --format=%s; git fetch -q --depth 2; git log --format=%s; git fetch -q --deepen 1; git log --format=%s; git fetch -q --unshallow; git log --format=%s; git fsck; git branch -r",
    )
    .await;
    assert_eq!(
        ours,
        "more\nmore\ncommit 3\nmore\ncommit 3\ncommit 2\nmore\ncommit 3\ncommit 2\ncommit 1\n  origin/HEAD -> origin/main\n  origin/main\n"
    );
}

#[tokio::test]
async fn only_what_is_new_is_asked_for() {
    let world = World::new(None);
    let mut bash = world.shell();
    ok(&mut bash, "cd /tmp; git clone -q https://git.test/up.git r").await;
    world.server.seen.lock().unwrap().clear();
    ok(&mut bash, "cd /tmp/r; git fetch; git push").await;
    let seen = world.server.seen.lock().unwrap().clone();
    // Two for the list of references of a fetch, one for that of a push.
    assert!(seen.len() <= 3, "{seen:?}");
    assert!(
        !seen
            .iter()
            .any(|s| s.contains("POST") && s.contains("receive-pack")),
        "{seen:?}"
    );
}

#[tokio::test]
async fn passwords_and_redirects() {
    let world = World::new(Some("me:se cret"));
    let mut bash = world.shell();
    let done = run(
        &mut bash,
        "cd /tmp; GIT_TERMINAL_PROMPT=0 git clone https://git.test/up.git x",
    )
    .await;
    assert_eq!(done.exit_code, 128);
    assert!(
        done.stderr
            .to_string()
            .contains("could not read Username for 'https://git.test'"),
        "{}",
        done.stderr
    );
    let done = run(
        &mut bash,
        "cd /tmp; git clone https://me:wrong@git.test/up.git x",
    )
    .await;
    assert_eq!(done.exit_code, 128);
    assert!(
        done.stderr
            .to_string()
            .contains("Authentication failed for 'https://git.test/up.git/'"),
        "{}",
        done.stderr
    );
    ok(
        &mut bash,
        "cd /tmp; git clone -q https://me:se%20cret@git.test/up.git a",
    )
    .await;
    ok(
        &mut bash,
        "cd /tmp; git config --global credential.helper '!f() { echo username=me; echo \"password=se cret\"; }; f'
         git clone -q https://git.test/old/up.git b; cd b; echo x > x; git add x; git commit -qm x; git push -q",
    )
    .await;
    // A host that is not allowed stays out of reach, also by redirect.
    let done = run(
        &mut bash,
        "cd /tmp; git clone https://git.test/away/up.git c",
    )
    .await;
    assert_eq!(done.exit_code, 128, "{}", done.stderr);
    let done = run(
        &mut bash,
        "cd /tmp; git clone https://elsewhere.test/up.git c",
    )
    .await;
    assert_eq!(done.exit_code, 128, "{}", done.stderr);
    assert!(!done.stderr.to_string().contains("cret"));
}

#[tokio::test]
async fn hooks_of_the_server_can_refuse() {
    let world = World::new(None);
    let hook = world.server.root.join("up.git/hooks/pre-receive");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho not today >&2\nexit 1\n").unwrap();
    executable(&hook);
    let mut bash = world.shell();
    ok(&mut bash, "cd /tmp; git clone -q https://git.test/up.git r; cd r; echo x > x; git add x; git commit -qm x").await;
    let done = run(&mut bash, "cd /tmp/r; git push").await;
    let text = done.stderr.to_string();
    assert_eq!(done.exit_code, 1, "{text}");
    assert!(text.contains("remote: not today"), "{text}");
    assert!(
        text.contains("! [remote rejected] main -> main (pre-receive hook declined)"),
        "{text}"
    );
}

#[cfg(unix)]
fn executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
#[cfg(not(unix))]
fn executable(_: &Path) {}
