//! An agent's work on a repository, all in memory: a commit, a branch with a
//! fix, a conflict in a merge, and what the history looks like afterwards.
//!
//! ```text
//! cargo run -p bashkit-git --example git_workflow
//! ```

#![allow(clippy::print_stdout, clippy::print_stderr)]

use bashkit::Bash;
use bashkit_git::Git;

const STEPS: &[(&str, &str)] = &[
    (
        "A repository with one commit",
        "git init -q -b main /repo && cd /repo && printf 'port = 80\\nhost = a\\n' > app.toml && git add . && git commit -m 'Add the config'",
    ),
    (
        "A fix on a branch",
        "git switch -c fix && sed -i 's/80/8080/' app.toml && git diff && git commit -qam 'Use another port'",
    ),
    (
        "Somebody else changed the same line",
        "git switch -q main && sed -i 's/80/443/' app.toml && git commit -qam 'Use TLS' && git merge fix || git status --short",
    ),
    (
        "Settle it",
        "git checkout --theirs app.toml && git add app.toml && git commit -qm 'Merge the fix' && cat app.toml",
    ),
    ("The history", "git log --graph --oneline --format=%s"),
];

#[tokio::main]
async fn main() -> bashkit::Result<()> {
    let mut bash = Bash::builder()
        .command("git", Git::new().author("Agent", "agent@example.com"))
        .build();
    for (title, script) in STEPS {
        let result = bash.exec(script).await?;
        println!("# {title}\n{}{}", result.stdout, result.stderr);
        assert_eq!(result.exit_code, 0, "{title}");
    }
    Ok(())
}
