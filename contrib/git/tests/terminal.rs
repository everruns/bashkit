//! `git commit` opens the editor of a terminal session.

use bashkit::Bash;
use bashkit::terminal::{Terminal, TerminalStatus};
use bashkit_git::Git;

async fn run(term: &mut Terminal, input: &str) -> TerminalStatus {
    term.send(input);
    term.run_until_idle().await
}

async fn git_repo_term() -> Terminal {
    let mut term =
        Terminal::new(Bash::builder().command("git", Git::new().author("A", "a@example.com")));
    run(
        &mut term,
        "mkdir /r && cd /r && git init -q && echo x > f && git add f\r",
    )
    .await;
    term
}

#[tokio::test]
async fn git_commit_without_m_opens_editor() {
    let mut term = git_repo_term().await;
    run(&mut term, "git commit\r").await;
    assert!(term.is_alternate_screen());
    assert!(
        term.screen_text()
            .contains("# Please enter the commit message")
    );
    run(&mut term, "Ofirst line\x1b:wq\r").await;
    assert!(!term.is_alternate_screen(), "{}", term.screen_text());
    run(&mut term, "git log --oneline\r").await;
    assert!(
        term.screen_text().contains(" first line"),
        "{}",
        term.screen_text()
    );
}

#[tokio::test]
async fn git_commit_editor_abort_paths() {
    let mut term = git_repo_term().await;
    // Template only: empty message aborts.
    run(&mut term, "git commit; echo st=$?\r").await;
    run(&mut term, ":wq\r").await;
    let text = term.screen_text();
    assert!(
        text.contains("Aborting commit due to empty commit message."),
        "{text}"
    );
    assert!(text.contains("st=1"), "{text}");
    // :cq aborts even with text typed.
    run(&mut term, "git commit; echo st=$?\r").await;
    run(&mut term, "Omsg\x1b:cq\r").await;
    assert!(term.screen_text().contains("problem with the editor"));
    // An editor bashkit lacks is reported, not run.
    run(&mut term, "EDITOR=emacs git commit; echo st=$?\r").await;
    assert!(!term.is_alternate_screen());
    let text = term.screen_text();
    assert!(text.contains("unable to start editor 'emacs'"), "{text}");
    run(&mut term, "echo $EDITOR\r").await;
    assert!(
        term.screen_text().ends_with("vi\n$"),
        "{}",
        term.screen_text()
    );
}

#[tokio::test]
async fn git_commit_with_nano_editor() {
    let mut term = git_repo_term().await;
    run(&mut term, "EDITOR=nano git commit\r").await;
    assert!(
        term.screen_text().contains("bashkit nano"),
        "{}",
        term.screen_text()
    );
    // Message on the first (empty) line, then ^X, Y, Enter.
    run(&mut term, "via nano\x18y\r").await;
    assert!(!term.is_alternate_screen());
    run(&mut term, "git log --oneline\r").await;
    assert!(
        term.screen_text().contains(" via nano"),
        "{}",
        term.screen_text()
    );
}
