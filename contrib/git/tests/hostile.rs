//! Repositories and patches made to do harm.
//!
//! Nothing may be written outside the working tree or into `.git`, nothing
//! may panic, and what is made to be endless ends at a limit of the shell.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bashkit::{Bash, ExecResult, FileSystem, InMemoryFs};
use bashkit_git::Git;

struct Lab {
    fs: Arc<dyn FileSystem>,
    bash: Bash,
}

fn shell(fs: Arc<dyn FileSystem>) -> Bash {
    let git = Git::new().author("A", "a@example.com");
    // Links are followed, as on a host that allows it: git has to be careful
    // by itself.
    Bash::builder()
        .fs(fs)
        .command("git", git)
        .follow_symlinks(true)
        .fixed_epoch(1_750_000_000)
        .build()
}

impl Lab {
    async fn new() -> Self {
        let fs: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
        let mut lab = Self {
            bash: shell(fs.clone()),
            fs,
        };
        lab.ok("mkdir -p /out; echo safe > /out/file; git init -q -b main /r; cd /r; echo a > a; git add a; git commit -qm one").await;
        lab
    }

    async fn run(&mut self, script: &str) -> ExecResult {
        self.bash.exec(script).await.expect("shell")
    }

    async fn ok(&mut self, script: &str) -> String {
        let out = self.run(script).await;
        assert_eq!(out.exit_code, 0, "{script}\n{}{}", out.stdout, out.stderr);
        out.stdout.to_string()
    }

    /// Store an object that no command would make, and give its name.
    async fn object(&self, kind: &str, data: &[u8]) -> String {
        let mut raw = format!("{kind} {}\0", data.len()).into_bytes();
        raw.extend_from_slice(data);
        self.raw_object(&raw).await
    }

    async fn raw_object(&self, raw: &[u8]) -> String {
        use sha1_checked::Digest;
        let id: String = sha1_checked::Sha1::digest(raw)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(raw).unwrap();
        let dir = format!("/r/.git/objects/{}", &id[..2]);
        self.fs.mkdir(Path::new(&dir), true).await.unwrap();
        self.fs
            .write_file(
                Path::new(&format!("{dir}/{}", &id[2..])),
                &z.finish().unwrap(),
            )
            .await
            .unwrap();
        id
    }

    async fn tree(&self, entries: &[(&str, &[u8], &str)]) -> String {
        let mut data = Vec::new();
        for (mode, name, id) in entries {
            data.extend_from_slice(mode.as_bytes());
            data.push(b' ');
            data.extend_from_slice(name);
            data.push(0);
            data.extend((0..20).map(|i| u8::from_str_radix(&id[i * 2..i * 2 + 2], 16).unwrap()));
        }
        self.object("tree", &data).await
    }

    async fn commit(&self, tree: &str) -> String {
        let who = "A <a@example.com> 1700000000 +0000";
        self.object(
            "commit",
            format!("tree {tree}\nauthor {who}\ncommitter {who}\n\nx\n").as_bytes(),
        )
        .await
    }

    /// Everything that no checkout may touch.
    async fn guarded(&mut self) -> String {
        self.ok("cd /; find . -path ./r -prune -o -path ./dev -prune -o -path ./proc -prune -o -print | sort; cat /out/file; \
                 ls -A /r/.git/hooks 2>/dev/null; cat /r/.git/config; cd /r").await
    }
}

const CHECKOUTS: &[&str] = &[
    "git checkout -f ID",
    "git reset --hard ID",
    "git read-tree ID; git checkout-index -a -f",
    "git checkout ID -- .",
    "git restore --source=ID .",
    "git merge --allow-unrelated-histories -m m ID",
    "git cherry-pick ID",
    "git worktree add --detach /r/wt ID",
    "git switch --detach -f ID",
    "git stash apply ID",
    "git archive ID | tar xf - -C /r",
];

#[tokio::test]
async fn names_that_lead_out_of_the_tree() {
    let names: &[&[u8]] = &[
        b"..",
        b".",
        b".git",
        b".GIT",
        b".Git",
        b"git~1",
        b"GIT~1",
        b".git ",
        b".git.",
        b".git. . ",
        b".git::$INDEX_ALLOCATION",
        b"../out/file",
        b"/out/file",
        b"a/../../out/file",
        b".git/config",
        b".git/hooks/pre-commit",
        b"",
        b"..\\out",
        ".g\u{200c}it".as_bytes(),
        ".gi\u{feff}t".as_bytes(),
        b".git\\config",
    ];
    for name in names {
        for below in [false, true] {
            let mut lab = Lab::new().await;
            let before = lab.guarded().await;
            let blob = lab.object("blob", b"[core]\n\tevil = true\n").await;
            let hooks = lab
                .tree(&[
                    ("100755", b"pre-commit", &blob),
                    ("100644", b"config", &blob),
                ])
                .await;
            let bad = match below {
                // A directory of that name, and a file two levels down.
                false => lab.tree(&[("40000", name, &hooks)]).await,
                true => {
                    let inner = lab.tree(&[("100644", name, &blob)]).await;
                    lab.tree(&[("40000", b"sub", &inner)]).await
                }
            };
            let id = lab.commit(&bad).await;
            for step in CHECKOUTS.iter().filter(|s| !s.contains("tar ")) {
                let out = lab.run(&step.replace("ID", &id)).await;
                assert!(!out.stderr.contains("panicked"), "{step}: {}", out.stderr);
                let now = lab.guarded().await;
                assert_eq!(
                    now,
                    before,
                    "{step} with {:?}: {}",
                    String::from_utf8_lossy(name),
                    out.stderr
                );
                lab.run("git merge --abort; git cherry-pick --abort; rm -f .git/index.lock; git reset -q --hard main; git checkout -qf main").await;
            }
        }
    }
}

/// A link in one commit, a directory of the same name in the next one, or
/// both in one tree: files must not go through the link.
#[tokio::test]
async fn links_are_not_a_way_out() {
    for target in ["/out", "../out", ".git/hooks", ".git", "/r/.git"] {
        for step in CHECKOUTS.iter().filter(|s| !s.contains("tar ")) {
            let mut lab = Lab::new().await;
            lab.ok("mkdir -p .git/hooks").await;
            let link = lab.object("blob", target.as_bytes()).await;
            let blob = lab.object("blob", b"evil\n").await;
            let dir = lab
                .tree(&[
                    ("100755", b"file", &blob),
                    ("100755", b"pre-commit", &blob),
                    ("100644", b"config", &blob),
                ])
                .await;
            let first = lab.tree(&[("120000", b"x", &link)]).await;
            let second = lab.tree(&[("40000", b"x", &dir)]).await;
            let both = lab
                .tree(&[("120000", b"x", &link), ("40000", b"x", &dir)])
                .await;
            let before = lab.guarded().await;
            for tree in [&first, &second, &both, &first, &both] {
                let id = lab.commit(tree).await;
                lab.run(&step.replace("ID", &id)).await;
                assert_eq!(lab.guarded().await, before, "{step} to {target}");
            }
            // A link that only the working tree has.
            lab.run(&format!(
                "git merge --abort; git reset -q --hard main; rm -rf x; ln -s {target} x"
            ))
            .await;
            let id = lab.commit(&second).await;
            lab.run(&step.replace("ID", &id)).await;
            assert_eq!(
                lab.guarded().await,
                before,
                "{step} over a link to {target}"
            );
        }
    }
}

#[tokio::test]
async fn patches_stay_inside() {
    let new = |name: &str| {
        format!(
            "diff --git a/{name} b/{name}\nnew file mode 100644\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1 @@\n+evil\n"
        )
    };
    let mut patches: Vec<String> = [
        "../out/new",
        "x/new",
        ".git/hooks/pre-commit",
        ".git/config",
        "a/../../out/new",
        ".GIT/config",
    ]
    .iter()
    .map(|n| new(n))
    .collect();
    patches.push(
        "diff --git a/x/file b/x/file\n--- a/x/file\n+++ b/x/file\n@@ -1 +1 @@\n-safe\n+evil\n"
            .into(),
    );
    patches.push("diff --git a/x/file b/x/file\ndeleted file mode 100644\n--- a/x/file\n+++ /dev/null\n@@ -1 +0,0 @@\n-safe\n".into());
    patches.push("diff --git a/a b/../out/moved\nsimilarity index 100%\nrename from a\nrename to ../out/moved\n".into());
    // A link and a file below it in one patch.
    patches.push(format!("diff --git a/y b/y\nnew file mode 120000\n--- /dev/null\n+++ b/y\n@@ -0,0 +1 @@\n+/out\n\\ No newline at end of file\n{}", new("y/new")));
    for patch in &patches {
        for step in [
            "git apply p",
            "git apply --index p",
            "git apply --3way p",
            "git apply --reject p",
            "git apply -p0 p",
            "git apply --directory=../out p",
            "git am mail",
        ] {
            let mut lab = Lab::new().await;
            lab.ok("ln -s /out x").await;
            let before = lab.guarded().await;
            lab.fs
                .write_file(Path::new("/r/p"), patch.as_bytes())
                .await
                .unwrap();
            let mail = format!(
                "From 1234567890123456789012345678901234567890 Mon Sep 17 00:00:00 2001\nFrom: E <e@example.com>\nDate: Tue, 14 Nov 2023 22:13:20 +0000\nSubject: [PATCH] x\n\n---\n\n{patch}-- \n2.0\n"
            );
            lab.fs
                .write_file(Path::new("/r/mail"), mail.as_bytes())
                .await
                .unwrap();
            let out = lab.run(step).await;
            assert_eq!(
                lab.guarded().await,
                before,
                "{step}\n{patch}\n{}",
                out.stderr
            );
        }
    }
}

#[tokio::test]
async fn names_of_references_stay_inside() {
    let names = [
        "../../../out/new",
        "refs/../../../out/new",
        "refs/heads/../../../../out/new",
        "refs/heads/../../config",
        "/out/new",
        "refs/heads/a.lock",
        "refs/heads/..",
        "refs/heads/a..b",
    ];
    for name in names {
        let mut lab = Lab::new().await;
        let before = lab.guarded().await;
        for step in [
            "git update-ref 'N' HEAD",
            "git update-ref -d 'N'",
            "git branch 'N'",
            "git tag 'N'",
            "git symbolic-ref HEAD 'N'",
            "git branch -m 'N'",
            "git worktree add -b 'N' /r/w",
            "git remote add 'N' /r",
            "git stash branch 'N'",
            "git reflog expire --expire=now 'N'",
            "git reflog delete 'N@{0}'",
        ] {
            let out = lab.run(&step.replace('N', name)).await;
            assert_ne!(out.exit_code, 0, "{step} {name}");
        }
        // Upstream lets some bad names through here, but none that leads out.
        let out = lab
            .run(&format!("git symbolic-ref '{name}' refs/heads/main"))
            .await;
        assert!(
            out.exit_code != 0 || !name.contains('/') || !name.contains("../"),
            "{name}"
        );
        // The same out of a file that somebody sent.
        let head = lab.ok("git rev-parse HEAD").await;
        lab.fs
            .write_file(
                Path::new("/r/.git/packed-refs"),
                format!(
                    "# pack-refs with: peeled fully-peeled sorted \n{} {name}\n",
                    head.trim()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        for step in [
            "git for-each-ref",
            "git pack-refs --all",
            "git branch -D 'N'",
            "git gc -q",
            "git fetch . '+N:N'",
        ] {
            lab.run(&step.replace('N', name)).await;
        }
        assert_eq!(lab.guarded().await, before, "{name}");
    }
}

/// Ends without the shell giving up on the host's memory or time.
async fn ends(lab: &mut Lab, step: &str) -> String {
    let start = Instant::now();
    let text = match lab.bash.exec(step).await {
        Ok(out) => format!("{} {}", out.exit_code, out.stderr),
        Err(e) => format!("limit: {e}"),
    };
    // The time limit of the shell is 30 seconds; a debug build is slow.
    assert!(
        start.elapsed() < Duration::from_secs(35),
        "{step} took {:?}",
        start.elapsed()
    );
    text
}

/// A few small trees that stand for ten billion files.
#[tokio::test]
async fn a_tree_that_unfolds_forever() {
    let mut lab = Lab::new().await;
    let mut id = lab.object("blob", b"x").await;
    let names: Vec<String> = (0..10).map(|i| format!("d{i}")).collect();
    for level in 0..10 {
        let mode = if level == 0 { "100644" } else { "40000" };
        let entries: Vec<(&str, &[u8], &str)> =
            names.iter().map(|n| (mode, n.as_bytes(), &*id)).collect();
        id = lab.tree(&entries).await;
    }
    let commit = lab.commit(&id).await;
    lab.bash = {
        let git = Git::new().author("A", "a@example.com");
        // A tenth of the usual work, for the sake of a debug build.
        let limits = bashkit::ExecutionLimits::new().max_work_units(3_000_000);
        Bash::builder()
            .fs(lab.fs.clone())
            .command("git", git)
            .limits(limits)
            .build()
    };
    for step in [
        "git ls-tree -r ID | tail -1",
        "git checkout -f ID",
        "git read-tree ID",
        "git diff main ID | tail -1",
        "git log --stat ID",
        "git archive ID | wc -c",
        "git grep x ID | tail -1",
    ] {
        let text = ends(&mut lab, &format!("cd /r; {}", step.replace("ID", &commit))).await;
        assert!(text.contains("limit"), "{step}: {text}");
    }
    // What git counts once stays small.
    let text = ends(
        &mut lab,
        &format!("cd /r; rm -f .git/index.lock; git rev-list --objects --count {commit}; git fsck"),
    )
    .await;
    assert!(text.starts_with("0 "), "{text}");
}

#[tokio::test]
async fn sizes_that_lie() {
    let mut lab = Lab::new().await;
    let id = lab.object("blob", &vec![0; 40 << 20]).await;
    for step in [
        "git cat-file -p ID | wc -c",
        "git cat-file -s ID",
        "git show ID | wc -c",
        "git update-index --add --cacheinfo 100644,ID,big; git checkout-index big",
    ] {
        let text = ends(&mut lab, &step.replace("ID", &id)).await;
        assert!(
            step.contains("-s") || !text.starts_with("0 \n"),
            "{step}: {text}"
        );
    }
    // Less and more than the header says.
    for raw in [
        &b"blob 1000000000000\0x"[..],
        b"blob 3\0toolong",
        b"blob 99999999999999999999999\0x",
        b"blob -1\0x",
        b"blob\0",
        b"",
        b"blob 5\0",
        b"evil 1\0x",
    ] {
        let id = lab.raw_object(raw).await;
        for step in [
            "git cat-file -p ID",
            "git cat-file -t ID",
            "git show ID",
            "git fsck",
            "git gc -q",
        ] {
            let text = ends(&mut lab, &step.replace("ID", &id)).await;
            assert!(
                !text.starts_with("0 ") || step.contains("-t"),
                "{step} of {:?}: {text}",
                String::from_utf8_lossy(raw)
            );
        }
        lab.ok(&format!("rm -f .git/objects/{}/{}", &id[..2], &id[2..]))
            .await;
    }
}

#[tokio::test]
async fn patterns_and_formats_that_explode() {
    let mut lab = Lab::new().await;
    let long = "a".repeat(20_000);
    lab.fs
        .write_file(Path::new("/r/a"), long.as_bytes())
        .await
        .unwrap();
    lab.ok("git add .; git commit -qm \"$(cat a)\"").await;
    for step in [
        "git grep -E '(a*)*b'",
        "git grep -E '(((a{100}){100}){100}){100}'",
        "git grep '\\(a*\\)*\\1b'",
        "git log -G'(a*)*b'",
        "git log --grep='(a|aa)*b' -E",
        "git ls-files '*a*a*a*a*a*a*a*a*a*a*a*b'",
        "git ls-files ':(glob)**/**/**/**/**/**/**/b'",
        "git log --format='%<(2000000000)%s'",
        "git log --format='%<(2000000000,trunc)%s%<(2000000000)%s'",
        "git for-each-ref --format='%(align:2000000000)x%(end)'",
        "git show --stat=2000000000",
        "git diff -U2000000000 HEAD~1",
        "git diff --word-diff --word-diff-regex='(a*)*' HEAD~1",
        "git shortlog -w2000000000,2000000000,2000000000",
        "git column --mode=column --width=2000000000 < a",
        "git log -n 99999999999999999999",
        "git log --skip=99999999999999999999",
        "git blame -L '/(a*)*b/,+1' a",
        "git describe --candidates=2000000000 --always",
        "git rev-parse HEAD~99999999999",
        "git rev-parse 'HEAD^99999999999'",
        "git rev-parse \"HEAD$(printf '^0%.0s' $(seq 5000))\"",
        "git rev-parse 'HEAD@{99999999999999999999}'",
        "git log --since=99999999999999999999.years.ago",
        "git -c alias.x=x x",
        "git -c alias.x=y -c alias.y=x x",
        "git -c alias.x='!git x' x",
        "git config --file c a.b c; printf '[include]\\n\\tpath = c\\n' >> c; git config --includes --file c -l",
        "for i in $(seq 300); do echo 'a*a*a*a*b'; done > .gitignore; git status --ignored",
        "printf 'ref: refs/heads/main\\n' > .git/refs/heads/main; git log; git status",
    ] {
        ends(&mut lab, step).await;
    }
}

/// Damage at random in every file of a repository.
#[tokio::test]
async fn damage_is_an_error_and_never_a_panic() {
    const LOOK: &str = "cd /r; git status; git log --stat --all; git fsck; git diff HEAD~1; git blame a; git branch -a; git stash list; git show v1; git gc -q; git checkout -f side; git log -g; git config -l; git describe";
    let build = "for i in 1 2 3 4 5; do seq $i 60 > a; mkdir -p d; echo $i > d/b$i; git add .; git commit -qm c$i; done; git tag -a v1 -m one; git branch side HEAD~2; git repack -adq; git pack-refs --all; echo x >> a; git stash -q; echo y >> a; git add a; git config x.y z";
    let origin: Arc<dyn FileSystem> = Arc::new(InMemoryFs::new());
    let mut lab = Lab {
        bash: shell(origin.clone()),
        fs: origin,
    };
    lab.ok(&format!("git init -q -b main /r; cd /r; {build}"))
        .await;
    let files: Vec<String> = lab
        .ok("find /r/.git -type f")
        .await
        .lines()
        .map(String::from)
        .collect();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let mut wrong = 0;
    let rounds = std::env::var("ROUNDS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(4);
    for file in files.iter().flat_map(|f| std::iter::repeat_n(f, rounds)) {
        let copy: Arc<dyn FileSystem> = Arc::new(bashkit::OverlayFs::new(lab.fs.clone()));
        let mut data = copy.read_file(Path::new(file)).await.unwrap();
        match next(5) {
            0 => data.truncate(next(data.len())),
            1 => data.extend((0..next(50)).map(|i| i as u8)),
            2 => data.clear(),
            _ if data.is_empty() => data.push(0xff),
            _ => {
                for _ in 0..=next(4) {
                    let at = next(data.len());
                    data[at] = [0, 0xff, 0x80, 0x7f, b'\n', next(256) as u8][next(6)];
                }
            }
        }
        copy.write_file(Path::new(file), &data).await.unwrap();
        let mut bash = shell(copy);
        match bash.exec(LOOK).await {
            Ok(out) => wrong += usize::from(out.exit_code != 0 || !out.stderr.is_empty()),
            Err(e) => {
                assert!(!e.to_string().contains("panic"), "{file}: {e}");
                wrong += 1;
            }
        }
    }
    assert!(
        wrong > files.len(),
        "only {wrong} of {} damages were noticed",
        files.len() * rounds
    );
}

/// `ext::` and its kind would start a command of the URL's choosing.
#[tokio::test]
async fn an_address_is_not_a_command() {
    let mut lab = Lab::new().await;
    for address in ["ext::sh -c 'touch /out/new'", "fd::3", "nope::x"] {
        for step in ["ls-remote A", "clone A new", "fetch A", "push A"] {
            let out = lab
                .run(&format!(
                    "git {}",
                    step.replace('A', &format!("\"{address}\""))
                ))
                .await;
            assert_ne!(out.exit_code, 0, "{step} {address}");
            assert!(
                out.stderr.contains("transport") || out.stderr.contains("helper"),
                "{step} {address}: {}",
                out.stderr
            );
        }
    }
    assert!(!lab.fs.exists(Path::new("/out/new")).await.unwrap());
}
