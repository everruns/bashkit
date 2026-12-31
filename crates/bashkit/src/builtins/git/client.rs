//! Git client implementation for Bashkit.
//!
//! Provides virtual git operations on the virtual filesystem.
//!
//! # Implementation Notes
//!
//! This implementation stores git state in a simplified format within the VFS.
//! For Phase 1, we implement local operations without full git object format
//! compatibility, focusing on the user-facing behavior and security model.
//!
//! Future phases may integrate more deeply with gitoxide for full compatibility.

use crate::shared_sort::SharedSort as _;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::error::{Error, Result};
use crate::fs::FileSystem;
use sha2::{Digest, Sha256};

use super::config::GitConfig;
use crate::builtins::grep_pattern::{CompileOptions, Syntax, compile};
use crate::fs::vfs_join;

/// Git client for virtual operations.
///
/// All operations work on the virtual filesystem and never access
/// the host's git installation or configuration.
#[derive(Debug, Clone)]
pub struct GitClient {
    config: GitConfig,
}

/// Result of git status command.
#[derive(Debug, Clone, Default)]
pub struct GitStatus {
    /// Current branch name
    pub branch: String,
    /// Staged files (ready to commit)
    pub staged: Vec<String>,
    /// Modified files (not staged)
    pub modified: Vec<String>,
    /// Untracked files
    pub untracked: Vec<String>,
}

/// A git commit entry.
#[derive(Debug, Clone)]
pub struct GitLogEntry {
    /// Commit hash (shortened)
    pub hash: String,
    /// Author name
    pub author: String,
    /// Commit timestamp (Unix time)
    pub timestamp: i64,
    /// Commit message
    pub message: String,
}

/// A remote entry.
#[derive(Debug, Clone)]
pub struct Remote {
    /// Remote name
    pub name: String,
    /// Remote URL
    pub url: String,
}

/// A branch entry.
#[derive(Debug, Clone)]
pub struct Branch {
    /// Branch name
    pub name: String,
    /// Whether this is the current branch
    pub current: bool,
}

impl GitClient {
    /// Create a new git client with the given configuration.
    pub fn new(config: GitConfig) -> Self {
        Self { config }
    }

    /// Get the git configuration.
    pub fn config(&self) -> &GitConfig {
        &self.config
    }

    /// The `.git` directory of `repo_path`, if this client made it.
    ///
    /// THREAT[TM-GIT-016]: the state kept here is not git's own format, so one
    /// write into a real repository (a writable host mount) destroys its index
    /// and branch. Every operation that writes, or that would misread real
    /// state, starts here. A real repository always shows itself: `init` and
    /// `clone` put entries under `objects/`, which this client leaves empty,
    /// and an index begins with a `DIRC` header. This client writes a text
    /// index at `init`, so repositories from earlier versions still pass.
    pub(super) async fn own_git_dir(fs: &Arc<dyn FileSystem>, repo_path: &Path) -> Result<PathBuf> {
        let git_dir = vfs_join(repo_path, ".git");
        if !fs.exists(&git_dir).await? {
            return Err(Error::Internal(format!(
                "fatal: not a git repository: {}",
                repo_path.display()
            )));
        }
        let objects = vfs_join(&git_dir, "objects");
        let index = vfs_join(&git_dir, "index");
        let own = fs.stat(&git_dir).await?.file_type.is_dir()
            && !(fs.exists(&objects).await? && !fs.read_dir(&objects).await?.is_empty())
            && fs.exists(&index).await?
            && !fs.read_file(&index).await?.starts_with(b"DIRC\0\0\0");
        if !own {
            return Err(Error::Internal(format!(
                "fatal: '{}' was made by another git and cannot be used here\n\
                 hint: bashkit's git keeps its own format; the repository was not changed",
                git_dir.display()
            )));
        }
        Ok(git_dir)
    }

    /// Initialize a new git repository.
    ///
    /// Creates the `.git` directory structure at the specified path.
    ///
    /// # Security (TM-GIT-005)
    ///
    /// The path must be within the virtual filesystem. Path traversal
    /// attacks are blocked by the VFS layer.
    pub async fn init(&self, fs: &Arc<dyn FileSystem>, repo_path: &Path) -> Result<String> {
        self.init_with_branch(fs, repo_path, "master").await
    }

    /// `git init -b <branch>`: HEAD points at `refs/heads/<branch>`.
    pub async fn init_with_branch(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        initial_branch: &str,
    ) -> Result<String> {
        let git_dir = vfs_join(repo_path, ".git");

        // Check if already initialized
        if fs.exists(&git_dir).await? {
            Self::own_git_dir(fs, repo_path).await?;
            return Ok(format!(
                "Reinitialized existing Git repository in {}/.git/\n",
                repo_path.display()
            ));
        }

        // Create .git directory structure
        fs.mkdir(&git_dir, true).await?;
        fs.mkdir(&vfs_join(&git_dir, "objects"), true).await?;
        fs.mkdir(&vfs_join(&git_dir, "refs"), true).await?;
        fs.mkdir(&vfs_join(&git_dir, "refs/heads"), true).await?;
        fs.mkdir(&vfs_join(&git_dir, "refs/tags"), true).await?;

        // Create HEAD pointing to the initial branch
        fs.write_file(
            &vfs_join(&git_dir, "HEAD"),
            format!("ref: refs/heads/{initial_branch}\n").as_bytes(),
        )
        .await?;

        // Create config with author info
        let config_content = format!(
            "[core]\n\
             \trepositoryformatversion = 0\n\
             \tfilemode = true\n\
             \tbare = false\n\
             [user]\n\
             \tname = {}\n\
             \temail = {}\n",
            self.config.author_name, self.config.author_email
        );
        fs.write_file(&vfs_join(&git_dir, "config"), config_content.as_bytes())
            .await?;

        // Create empty index
        fs.write_file(&vfs_join(&git_dir, "index"), b"").await?;

        Ok(format!(
            "Initialized empty Git repository in {}/.git/\n",
            repo_path.display()
        ))
    }

    /// Get or set a git config value.
    ///
    /// # Security (TM-GIT-003)
    ///
    /// Only reads from the repository's `.git/config`. Never accesses
    /// host's `~/.gitconfig` or system git config.
    pub async fn config_get(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        key: &str,
    ) -> Result<Option<String>> {
        let config_path = vfs_join(repo_path, ".git/config");

        if !fs.exists(&config_path).await? {
            return Err(Error::Internal(format!(
                "fatal: not a git repository: {}",
                repo_path.display()
            )));
        }

        let content = fs.read_file(&config_path).await?;
        let content = String::from_utf8_lossy(&content);

        // Simple config parser - looks for key = value
        let key_lower = key.to_lowercase();
        let parts: Vec<&str> = key_lower.split('.').collect();

        if parts.len() != 2 {
            return Err(Error::Internal(format!(
                "fatal: '{key}': only keys of the form section.name are supported"
            )));
        }

        let (section, name) = (parts[0], parts[1]);
        let mut in_section = false;

        for line in content.lines() {
            let line = line.trim();

            // Check for section header
            if line.starts_with('[') && line.ends_with(']') {
                let sect = &line[1..line.len() - 1].to_lowercase();
                in_section = sect == section;
                continue;
            }

            // Check for key = value in the right section.
            // Sanitize returned value to strip control characters (TM-GIT-015).
            if in_section
                && let Some((k, v)) = line.split_once('=')
                && k.trim().to_lowercase() == name
            {
                return Ok(Some(super::sanitize_git_output(v.trim())));
            }
        }

        Ok(None)
    }

    /// Set a git config value.
    pub async fn config_set(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        key: &str,
        value: &str,
    ) -> Result<()> {
        let config_path = vfs_join(&Self::own_git_dir(fs, repo_path).await?, "config");
        let content = fs.read_file(&config_path).await?;
        let content = String::from_utf8_lossy(&content);

        let key_lower = key.to_lowercase();
        let parts: Vec<&str> = key_lower.split('.').collect();

        if parts.len() != 2 {
            return Err(Error::Internal(format!("error: invalid key: {}", key)));
        }

        let (section, name) = (parts[0], parts[1]);

        // Rebuild config with updated value
        let mut new_content = String::new();
        let mut in_section = false;
        let mut found = false;
        let mut section_exists = false;

        for line in content.lines() {
            let trimmed = line.trim();

            // Check for section header
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                // If we were in the target section and didn't find the key, add it
                if in_section && !found {
                    new_content.push_str(&format!("\t{} = {}\n", name, value));
                    found = true;
                }

                let sect = &trimmed[1..trimmed.len() - 1].to_lowercase();
                in_section = sect == section;
                if in_section {
                    section_exists = true;
                }
                new_content.push_str(line);
                new_content.push('\n');
                continue;
            }

            // Check for key = value in the right section
            if in_section
                && let Some((k, _)) = trimmed.split_once('=')
                && k.trim().to_lowercase() == name
            {
                // Replace this line
                new_content.push_str(&format!("\t{} = {}\n", name, value));
                found = true;
                continue;
            }

            new_content.push_str(line);
            new_content.push('\n');
        }

        // If we were in the target section at the end and didn't find the key
        if in_section && !found {
            new_content.push_str(&format!("\t{} = {}\n", name, value));
        }

        // If section doesn't exist, add it
        if !section_exists {
            new_content.push_str(&format!("[{}]\n\t{} = {}\n", section, name, value));
        }

        fs.write_file(&config_path, new_content.as_bytes()).await?;
        Ok(())
    }

    /// Add files to the staging area.
    pub async fn add(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        paths: &[&str],
    ) -> Result<()> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let index_path = vfs_join(&git_dir, "index");

        // Load current index
        let mut staged: HashSet<String> = HashSet::new();
        if fs.exists(&index_path).await? {
            let content = fs.read_file(&index_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() {
                    staged.insert(line.to_string());
                }
            }
        }

        // Add files
        for path_str in paths {
            let path = if Path::new(path_str).has_root() {
                PathBuf::from(path_str)
            } else {
                vfs_join(repo_path, path_str)
            };
            let path = crate::fs::normalize_path(&path);
            let Ok(rel_path) = path.strip_prefix(repo_path) else {
                return Err(Error::Internal(format!(
                    "fatal: {path_str}: '{path_str}' is outside repository at '{}'",
                    repo_path.display()
                )));
            };
            if rel_path.starts_with(".git") {
                continue;
            }

            if !fs.exists(&path).await? {
                return Err(Error::Internal(format!(
                    "fatal: pathspec '{path_str}' did not match any files"
                )));
            }
            if fs.stat(&path).await?.file_type.is_dir() {
                self.add_directory_recursive(fs, repo_path, &path, &mut staged)
                    .await?;
            } else {
                staged.insert(rel_path.to_string_lossy().to_string());
            }
        }

        // Write index
        let index_content: String = staged.into_iter().collect::<Vec<_>>().join("\n");
        fs.write_file(&index_path, index_content.as_bytes()).await?;

        Ok(())
    }

    /// Recursively add files from a directory.
    async fn add_directory_recursive(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        dir: &Path,
        staged: &mut HashSet<String>,
    ) -> Result<()> {
        let entries = fs.read_dir(dir).await?;

        for entry in entries {
            let name = &entry.name;

            // Skip .git directory
            if name == ".git" {
                continue;
            }

            let path = vfs_join(dir, name);
            let rel_path = path
                .strip_prefix(repo_path)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();

            if entry.metadata.file_type.is_dir() {
                Box::pin(self.add_directory_recursive(fs, repo_path, &path, staged)).await?;
            } else {
                staged.insert(rel_path);
            }
        }

        Ok(())
    }

    /// Create a commit.
    ///
    /// # Security (TM-GIT-002)
    ///
    /// Uses the configured author identity, never reads from host.
    pub async fn commit(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        message: &str,
        when: chrono::DateTime<chrono::Utc>,
    ) -> Result<String> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let index_path = vfs_join(&git_dir, "index");
        let commits_path = vfs_join(&git_dir, "commits");

        // Check if there are staged files
        if !fs.exists(&index_path).await? {
            return Err(Error::Internal(
                "nothing to commit, working tree clean".to_string(),
            ));
        }

        let index_content = fs.read_file(&index_path).await?;
        let index_content = String::from_utf8_lossy(&index_content);

        if index_content.trim().is_empty() {
            return Err(Error::Internal(
                "nothing to commit, working tree clean".to_string(),
            ));
        }

        let timestamp = when.timestamp();

        // Load existing commits
        let mut commits = String::new();
        if fs.exists(&commits_path).await? {
            let content = fs.read_file(&commits_path).await?;
            commits = String::from_utf8_lossy(&content).to_string();
        }

        // Like git, the id depends on the parent, the content and the message:
        // the time alone repeats within a second and under a fixed clock.
        let mut digest = Sha256::new();
        for part in [
            commits.as_str(),
            &index_content,
            &timestamp.to_string(),
            message,
        ] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part);
        }
        let id = digest.finalize();
        let hash = format!("{:02x}{:02x}{:02x}{:02x}", id[0], id[1], id[2], id[3]);

        // Add new commit
        let commit_entry = format!(
            "{}|{}|{}|{}|{}\n",
            hash,
            self.config.author_name,
            self.config.author_email,
            timestamp,
            message.replace('|', "\\|").replace('\n', "\\n")
        );
        commits = commit_entry + &commits;

        // Ensure commits directory parent exists
        if !fs.exists(commits_path.parent().unwrap_or(&git_dir)).await? {
            fs.mkdir(&git_dir, true).await?;
        }

        fs.write_file(&commits_path, commits.as_bytes()).await?;

        // Track committed files by adding staged files to the tracked set
        let tracked_path = vfs_join(&git_dir, "tracked");
        let mut tracked: HashSet<String> = HashSet::new();
        if fs.exists(&tracked_path).await? {
            let content = fs.read_file(&tracked_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() {
                    tracked.insert(line.to_string());
                }
            }
        }

        // Add staged files to tracked
        for line in index_content.lines() {
            if !line.is_empty() {
                tracked.insert(line.to_string());
            }
        }

        // Write tracked files
        let tracked_content: String = tracked.into_iter().collect::<Vec<_>>().join("\n");
        fs.write_file(&tracked_path, tracked_content.as_bytes())
            .await?;

        // Clear index after commit
        fs.write_file(&index_path, b"").await?;

        // Move the branch that HEAD names, or HEAD itself when detached.
        let head_path = vfs_join(&git_dir, "HEAD");
        let head = fs.read_file(&head_path).await?;
        let head = String::from_utf8_lossy(&head);
        let place = match head.trim().strip_prefix("ref: refs/heads/") {
            Some(branch) => {
                Self::validate_ref_name(branch)?;
                let path = vfs_join(&vfs_join(&git_dir, "refs/heads"), branch);
                if let Some(parent) = path.parent() {
                    fs.mkdir(parent, true).await?;
                }
                fs.write_file(&path, hash.as_bytes()).await?;
                super::sanitize_git_output(branch)
            }
            None => {
                fs.write_file(&head_path, hash.as_bytes()).await?;
                "detached HEAD".to_string()
            }
        };

        Ok(format!(
            "[{place} {}] {}\n",
            &hash[..7.min(hash.len())],
            message.lines().next().unwrap_or(message)
        ))
    }

    /// Get repository status.
    pub async fn status(&self, fs: &Arc<dyn FileSystem>, repo_path: &Path) -> Result<GitStatus> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let index_path = vfs_join(&git_dir, "index");

        let mut status = GitStatus {
            branch: "master".to_string(),
            ..Default::default()
        };

        // Read HEAD to get branch
        let head_path = vfs_join(&git_dir, "HEAD");
        if fs.exists(&head_path).await? {
            let content = fs.read_file(&head_path).await?;
            let content = String::from_utf8_lossy(&content);
            if let Some(branch) = content.strip_prefix("ref: refs/heads/") {
                status.branch = branch.trim().to_string();
            }
        }

        // Load staged files
        let mut staged_files: HashSet<String> = HashSet::new();
        if fs.exists(&index_path).await? {
            let content = fs.read_file(&index_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() {
                    staged_files.insert(line.to_string());
                    status.staged.push(line.to_string());
                }
            }
        }

        // Load tracked (committed) files
        let tracked_path = vfs_join(&git_dir, "tracked");
        let mut tracked_files: HashSet<String> = HashSet::new();
        if fs.exists(&tracked_path).await? {
            let content = fs.read_file(&tracked_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() {
                    tracked_files.insert(line.to_string());
                }
            }
        }

        // Find all files in repo (excluding .git)
        let all_files = self.list_files_recursive(fs, repo_path, repo_path).await?;

        // Files not in staging or tracked are untracked
        for file in all_files {
            if !staged_files.contains(&file) && !tracked_files.contains(&file) {
                status.untracked.push(file);
            }
        }

        status.staged.shared_sort();
        status.modified.shared_sort();
        status.untracked.shared_sort();

        Ok(status)
    }

    /// List all files recursively.
    async fn list_files_recursive(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        dir: &Path,
    ) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let entries = fs.read_dir(dir).await?;

        for entry in entries {
            let name = &entry.name;

            // Skip .git directory
            if name == ".git" {
                continue;
            }

            let path = vfs_join(dir, name);
            let rel_path = path
                .strip_prefix(repo_path)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();

            if entry.metadata.file_type.is_dir() {
                let sub_files = Box::pin(self.list_files_recursive(fs, repo_path, &path)).await?;
                files.extend(sub_files);
            } else {
                files.push(rel_path);
            }
        }

        Ok(files)
    }

    /// Get commit log.
    pub async fn log(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        limit: Option<usize>,
    ) -> Result<Vec<GitLogEntry>> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let commits_path = vfs_join(&git_dir, "commits");

        let mut entries = Vec::new();

        if fs.exists(&commits_path).await? {
            let content = fs.read_file(&commits_path).await?;
            let content = String::from_utf8_lossy(&content);

            for line in content.lines() {
                if line.is_empty() {
                    continue;
                }

                let parts: Vec<&str> = line.splitn(5, '|').collect();
                if parts.len() >= 5 {
                    entries.push(GitLogEntry {
                        hash: parts[0].to_string(),
                        author: format!("{} <{}>", parts[1], parts[2]),
                        timestamp: parts[3].parse().unwrap_or(0),
                        message: parts[4].replace("\\|", "|").replace("\\n", "\n"),
                    });
                }

                if let Some(limit) = limit
                    && entries.len() >= limit
                {
                    break;
                }
            }
        }

        Ok(entries)
    }

    /// Format git log output.
    ///
    /// Author names and commit messages are sanitized to strip control
    /// characters (TM-GIT-015).
    pub fn format_log(&self, entries: &[GitLogEntry]) -> String {
        let mut output = String::new();

        for entry in entries {
            output.push_str(&format!("commit {}\n", entry.hash));
            output.push_str(&format!(
                "Author: {}\n",
                super::sanitize_git_output(&entry.author)
            ));

            // Format timestamp
            if let Some(dt) = chrono::DateTime::from_timestamp(entry.timestamp, 0) {
                output.push_str(&format!(
                    "Date:   {}\n",
                    dt.format("%a %b %d %H:%M:%S %Y %z")
                ));
            }

            output.push('\n');
            let sanitized_msg = super::sanitize_git_output(&entry.message);
            for line in sanitized_msg.lines() {
                output.push_str(&format!("    {}\n", line));
            }
            output.push('\n');
        }

        output
    }

    /// Format `git log --oneline` output, sanitized like [`Self::format_log`].
    pub(super) fn format_log_oneline(&self, entries: &[GitLogEntry]) -> String {
        entries
            .iter()
            .map(|entry| {
                let subject = entry.message.lines().next().unwrap_or("");
                format!(
                    "{} {}\n",
                    entry.hash.get(..7).unwrap_or(&entry.hash),
                    super::sanitize_git_output(subject)
                )
            })
            .collect()
    }

    /// Format `git status --porcelain` output, sanitized like
    /// [`Self::format_status`].
    pub(super) fn format_status_short(&self, status: &GitStatus) -> String {
        [
            ("A ", &status.staged),
            (" M", &status.modified),
            ("??", &status.untracked),
        ]
        .into_iter()
        .flat_map(|(mark, files)| files.iter().map(move |file| (mark, file)))
        .map(|(mark, file)| format!("{mark} {}\n", super::sanitize_git_output(file)))
        .collect()
    }

    /// Format git status output.
    ///
    /// Branch names and file paths are sanitized to strip control
    /// characters (TM-GIT-015).
    pub fn format_status(&self, status: &GitStatus) -> String {
        let mut output = String::new();

        output.push_str(&format!(
            "On branch {}\n",
            super::sanitize_git_output(&status.branch)
        ));

        if !status.staged.is_empty() {
            output.push_str("\nChanges to be committed:\n");
            output.push_str("  (use \"git restore --staged <file>...\" to unstage)\n");
            for file in &status.staged {
                output.push_str(&format!(
                    "\tnew file:   {}\n",
                    super::sanitize_git_output(file)
                ));
            }
        }

        if !status.modified.is_empty() {
            output.push_str("\nChanges not staged for commit:\n");
            output.push_str("  (use \"git add <file>...\" to update what will be committed)\n");
            for file in &status.modified {
                output.push_str(&format!(
                    "\tmodified:   {}\n",
                    super::sanitize_git_output(file)
                ));
            }
        }

        if !status.untracked.is_empty() {
            output.push_str("\nUntracked files:\n");
            output.push_str("  (use \"git add <file>...\" to include in what will be committed)\n");
            for file in &status.untracked {
                output.push_str(&format!("\t{}\n", super::sanitize_git_output(file)));
            }
        }

        if status.staged.is_empty() && status.modified.is_empty() && status.untracked.is_empty() {
            output.push_str("\nnothing to commit, working tree clean\n");
        }

        output
    }

    // ==================== Remote Operations (Phase 2) ====================

    /// Add a remote to the repository.
    pub async fn remote_add(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        name: &str,
        url: &str,
    ) -> Result<()> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;

        // Validate URL against allowlist
        self.config.is_url_allowed(url).map_err(Error::Internal)?;

        // Store remote in .git/remotes file
        let remotes_path = vfs_join(&git_dir, "remotes");
        let mut remotes = String::new();
        if fs.exists(&remotes_path).await? {
            let content = fs.read_file(&remotes_path).await?;
            remotes = String::from_utf8_lossy(&content).to_string();

            // Check if remote already exists
            for line in remotes.lines() {
                if let Some((existing_name, _)) = line.split_once('|')
                    && existing_name == name
                {
                    return Err(Error::Internal(format!(
                        "error: remote {} already exists",
                        name
                    )));
                }
            }
        }

        // Add new remote
        remotes.push_str(&format!("{}|{}\n", name, url));
        fs.write_file(&remotes_path, remotes.as_bytes()).await?;

        Ok(())
    }

    /// Remove a remote from the repository.
    pub async fn remote_remove(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        name: &str,
    ) -> Result<()> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let remotes_path = vfs_join(&git_dir, "remotes");

        if !fs.exists(&remotes_path).await? {
            return Err(Error::Internal(format!("error: no such remote: {}", name)));
        }

        let content = fs.read_file(&remotes_path).await?;
        let content = String::from_utf8_lossy(&content);

        let mut found = false;
        let mut new_content = String::new();
        for line in content.lines() {
            if let Some((existing_name, _)) = line.split_once('|')
                && existing_name == name
            {
                found = true;
                continue;
            }
            new_content.push_str(line);
            new_content.push('\n');
        }

        if !found {
            return Err(Error::Internal(format!("error: no such remote: {}", name)));
        }

        fs.write_file(&remotes_path, new_content.as_bytes()).await?;
        Ok(())
    }

    /// List all remotes.
    pub async fn remote_list(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
    ) -> Result<Vec<Remote>> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let remotes_path = vfs_join(&git_dir, "remotes");

        let mut remotes = Vec::new();

        if fs.exists(&remotes_path).await? {
            let content = fs.read_file(&remotes_path).await?;
            let content = String::from_utf8_lossy(&content);

            for line in content.lines() {
                if let Some((name, url)) = line.split_once('|') {
                    remotes.push(Remote {
                        name: name.to_string(),
                        url: url.to_string(),
                    });
                }
            }
        }

        Ok(remotes)
    }

    /// Clone a repository.
    ///
    /// # Note
    ///
    /// In virtual mode, this validates the URL against the allowlist
    /// but actual network operations are not supported.
    pub async fn clone(
        &self,
        _fs: &Arc<dyn FileSystem>,
        url: &str,
        _dest: &Path,
    ) -> Result<String> {
        // Validate URL
        self.config.is_url_allowed(url).map_err(Error::Internal)?;

        // Return virtual mode message
        Err(Error::Internal(format!(
            "git clone: network operations not supported in virtual mode\n\
             hint: URL '{}' passed allowlist validation\n\
             hint: to clone, use a pre-populated virtual filesystem instead",
            url
        )))
    }

    /// Fetch from a remote.
    ///
    /// # Note
    ///
    /// In virtual mode, this validates the URL against the allowlist
    /// but actual network operations are not supported.
    pub async fn fetch(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        remote: &str,
    ) -> Result<String> {
        // Get remote URL
        let remotes = self.remote_list(fs, repo_path).await?;
        let remote_entry = remotes
            .iter()
            .find(|r| r.name == remote)
            .ok_or_else(|| Error::Internal(format!("error: remote '{}' not found", remote)))?;

        // Validate URL
        self.config
            .is_url_allowed(&remote_entry.url)
            .map_err(Error::Internal)?;

        // Return virtual mode message
        Err(Error::Internal(format!(
            "git fetch: network operations not supported in virtual mode\n\
             hint: remote '{}' URL '{}' passed allowlist validation",
            remote, remote_entry.url
        )))
    }

    /// Push to a remote.
    ///
    /// # Note
    ///
    /// In virtual mode, this validates the URL against the allowlist
    /// but actual network operations are not supported.
    pub async fn push(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        remote: &str,
    ) -> Result<String> {
        // Get remote URL
        let remotes = self.remote_list(fs, repo_path).await?;
        let remote_entry = remotes
            .iter()
            .find(|r| r.name == remote)
            .ok_or_else(|| Error::Internal(format!("error: remote '{}' not found", remote)))?;

        // Validate URL
        self.config
            .is_url_allowed(&remote_entry.url)
            .map_err(Error::Internal)?;

        // Return virtual mode message
        Err(Error::Internal(format!(
            "git push: network operations not supported in virtual mode\n\
             hint: remote '{}' URL '{}' passed allowlist validation",
            remote, remote_entry.url
        )))
    }

    /// Pull from a remote.
    ///
    /// # Note
    ///
    /// In virtual mode, this validates the URL against the allowlist
    /// but actual network operations are not supported.
    pub async fn pull(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        remote: &str,
    ) -> Result<String> {
        // Get remote URL
        let remotes = self.remote_list(fs, repo_path).await?;
        let remote_entry = remotes
            .iter()
            .find(|r| r.name == remote)
            .ok_or_else(|| Error::Internal(format!("error: remote '{}' not found", remote)))?;

        // Validate URL
        self.config
            .is_url_allowed(&remote_entry.url)
            .map_err(Error::Internal)?;

        // Return virtual mode message
        Err(Error::Internal(format!(
            "git pull: network operations not supported in virtual mode\n\
             hint: remote '{}' URL '{}' passed allowlist validation",
            remote, remote_entry.url
        )))
    }

    // ==================== Advanced Operations (Phase 3) ====================

    /// List all branches.
    pub async fn branch_list(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
    ) -> Result<Vec<Branch>> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let refs_heads = vfs_join(&git_dir, "refs/heads");

        // Get current branch
        let current_branch = self.get_current_branch(fs, repo_path).await?;

        let mut branches = Vec::new();

        if fs.exists(&refs_heads).await? {
            let entries = fs.read_dir(&refs_heads).await?;
            for entry in entries {
                if !entry.metadata.file_type.is_dir() {
                    let name = entry.name.clone();
                    branches.push(Branch {
                        current: name == current_branch,
                        name,
                    });
                }
            }
        }

        // Sort branches, current first
        branches.shared_sort_by(|a, b| {
            if a.current && !b.current {
                std::cmp::Ordering::Less
            } else if !a.current && b.current {
                std::cmp::Ordering::Greater
            } else {
                a.name.cmp(&b.name)
            }
        });

        Ok(branches)
    }

    /// Get the current branch name.
    async fn get_current_branch(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
    ) -> Result<String> {
        let git_dir = vfs_join(repo_path, ".git");
        let head_path = vfs_join(&git_dir, "HEAD");

        if fs.exists(&head_path).await? {
            let content = fs.read_file(&head_path).await?;
            let content = String::from_utf8_lossy(&content);
            if let Some(branch) = content.trim().strip_prefix("ref: refs/heads/") {
                return Ok(branch.to_string());
            }
        }

        Ok("master".to_string())
    }

    /// THREAT[TM-GIT-014]: Validate git ref name to prevent path injection.
    /// Rejects `..`, control chars, trailing `.lock`, leading/trailing dots,
    /// and other patterns that could escape refs/heads/.
    fn validate_ref_name(name: &str) -> Result<()> {
        if name.is_empty() {
            return Err(Error::Internal(
                "fatal: invalid ref name: empty".to_string(),
            ));
        }
        if name.contains("..") || name.contains("//") || name.starts_with('/') {
            return Err(Error::Internal(format!(
                "fatal: '{name}' is not a valid branch name (path traversal)"
            )));
        }
        if name.starts_with('.') || name.ends_with('.') || name.ends_with(".lock") {
            return Err(Error::Internal(format!(
                "fatal: '{name}' is not a valid branch name"
            )));
        }
        if name.starts_with('-') {
            return Err(Error::Internal(format!(
                "fatal: '{name}' is not a valid branch name (starts with dash)"
            )));
        }
        for ch in name.chars() {
            if ch.is_ascii_control() || ch == ' ' || ch == '~' || ch == '^' || ch == ':' {
                return Err(Error::Internal(format!(
                    "fatal: '{name}' is not a valid branch name (invalid character)"
                )));
            }
        }
        Ok(())
    }

    /// Validate a user pathspec before joining with `repo_path`.
    ///
    /// Git inspection commands must never let absolute paths or `..` escape the
    /// repository root. The VFS normalizes traversal when reading, so reject it
    /// before constructing any candidate path. Control characters are also
    /// rejected up front to prevent terminal-control / multi-line error output.
    fn validate_repo_pathspec(pathspec: &str) -> Result<PathBuf> {
        if pathspec.is_empty() {
            return Err(Error::Internal(
                "fatal: empty pathspec is outside repository".to_string(),
            ));
        }
        // Reject control characters before they appear in any error string.
        if pathspec.chars().any(|c| c.is_control()) {
            return Err(Error::Internal(
                "fatal: pathspec contains invalid characters".to_string(),
            ));
        }
        let path = Path::new(pathspec);
        let mut clean = PathBuf::new();

        for component in path.components() {
            match component {
                // `PathBuf::push` would insert the host separator here, so the
                // cleaned pathspec would not be a VFS path on Windows (#2425).
                Component::Normal(part) => clean = vfs_join(&clean, part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(Error::Internal(format!(
                        "fatal: pathspec '{}' is outside repository",
                        pathspec
                    )));
                }
            }
        }

        // All components were CurDir (e.g. ".", "./", ".//") — treat as repo root
        if clean.as_os_str().is_empty() {
            return Ok(PathBuf::from("."));
        }

        Ok(clean)
    }

    fn tracked_file_matches_pathspec(file: &str, pathspec: &Path) -> bool {
        // "." matches every file in the repository
        if pathspec == Path::new(".") {
            return true;
        }
        let file_path = Path::new(file);
        file_path == pathspec || file_path.starts_with(pathspec)
    }

    /// Create a new branch.
    pub async fn branch_create(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        name: &str,
    ) -> Result<()> {
        Self::validate_ref_name(name)?;
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let refs_heads = vfs_join(&git_dir, "refs/heads");
        let branch_path = vfs_join(&refs_heads, name);

        if fs.exists(&branch_path).await? {
            return Err(Error::Internal(format!(
                "fatal: a branch named '{}' already exists",
                name
            )));
        }

        // Get current HEAD commit
        let head_ref = vfs_join(&refs_heads, self.get_current_branch(fs, repo_path).await?);
        let commit_hash = if fs.exists(&head_ref).await? {
            let content = fs.read_file(&head_ref).await?;
            String::from_utf8_lossy(&content).trim().to_string()
        } else {
            // No commits yet
            return Err(Error::Internal(
                "fatal: not a valid object name: 'master'".to_string(),
            ));
        };

        // Create branch pointing to current commit
        if !fs.exists(&refs_heads).await? {
            fs.mkdir(&refs_heads, true).await?;
        }
        fs.write_file(&branch_path, commit_hash.as_bytes()).await?;

        Ok(())
    }

    /// Delete a branch.
    pub async fn branch_delete(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        name: &str,
    ) -> Result<()> {
        Self::validate_ref_name(name)?;
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let branch_path = vfs_join(&vfs_join(&git_dir, "refs/heads"), name);

        // Can't delete current branch
        let current = self.get_current_branch(fs, repo_path).await?;
        if current == name {
            return Err(Error::Internal(format!(
                "error: cannot delete branch '{}' checked out at '{}'",
                name,
                repo_path.display()
            )));
        }

        if !fs.exists(&branch_path).await? {
            return Err(Error::Internal(format!(
                "error: branch '{}' not found",
                name
            )));
        }

        fs.remove(&branch_path, false).await?;
        Ok(())
    }

    /// Checkout a branch or commit.
    pub async fn checkout(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        target: &str,
    ) -> Result<String> {
        Self::validate_ref_name(target)?;
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let head_path = vfs_join(&git_dir, "HEAD");
        let branch_path = vfs_join(&vfs_join(&git_dir, "refs/heads"), target);
        // No commit keeps file contents, so only a switch that leaves the
        // files as they are can be done.
        let current = self.resolve_ref(fs, &git_dir, "HEAD").await?;
        let other_commit = || {
            Error::Internal(format!(
                "fatal: cannot switch to '{target}': it is a different commit, and bashkit's git \
                 does not store file contents\nhint: nothing was changed"
            ))
        };

        // Check if target is a branch
        if fs.exists(&branch_path).await? {
            if self.resolve_ref(fs, &git_dir, target).await? != current {
                return Err(other_commit());
            }
            // Update HEAD to point to branch
            let head_content = format!("ref: refs/heads/{}", target);
            fs.write_file(&head_path, head_content.as_bytes()).await?;
            Ok(format!("Switched to branch '{}'\n", target))
        } else {
            // Check if it's a commit hash (simplified - just check if it looks like a hash)
            if target.len() >= 7 && target.chars().all(|c| c.is_ascii_hexdigit()) {
                if !current.starts_with(target) {
                    return Err(other_commit());
                }
                // Detached HEAD
                fs.write_file(&head_path, current.as_bytes()).await?;
                Ok(format!(
                    "Note: switching to '{}'.\n\n\
                     You are in 'detached HEAD' state.\n",
                    target
                ))
            } else {
                Err(Error::Internal(format!(
                    "error: pathspec '{}' did not match any file(s) known to git",
                    target
                )))
            }
        }
    }

    /// Error for what would need the contents of committed files.
    fn no_contents(what: &str) -> Error {
        Error::Internal(format!(
            "fatal: '{what}' is not supported: bashkit's git does not store file contents\n\
             hint: nothing was changed"
        ))
    }

    /// Show diff between working tree and HEAD (or between commits).
    ///
    /// Always an error: contents are not stored, so there is nothing to compare.
    pub async fn diff(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        _from: Option<&str>,
        _to: Option<&str>,
    ) -> Result<String> {
        Self::own_git_dir(fs, repo_path).await?;
        Err(Self::no_contents("diff"))
    }

    /// Reset HEAD to a commit.
    pub async fn reset(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        mode: &str,
        target: Option<&str>,
    ) -> Result<String> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;

        if !matches!(mode, "--soft" | "--mixed" | "--hard") {
            return Err(Error::Internal(format!(
                "error: unknown switch `{}`",
                mode.trim_start_matches('-')
            )));
        }
        if mode == "--hard" {
            return Err(Self::no_contents("reset --hard"));
        }
        if let Some(target) = target
            && target != "HEAD"
        {
            let current = self.resolve_ref(fs, &git_dir, "HEAD").await?;
            if self.resolve_ref(fs, &git_dir, target).await? != current {
                return Err(Error::Internal(format!(
                    "fatal: cannot reset to '{target}': only HEAD is supported\n\
                     hint: nothing was changed"
                )));
            }
        }
        // `--soft` keeps the index, and HEAD is where it was.
        if mode == "--soft" {
            return Ok(String::new());
        }
        let tracked = self.read_lines(fs, &vfs_join(&git_dir, "tracked")).await?;
        let index_path = vfs_join(&git_dir, "index");
        let mut changed = self.read_lines(fs, &index_path).await?;
        fs.write_file(&index_path, b"").await?;
        changed.retain(|file| tracked.contains(file));
        if changed.is_empty() {
            return Ok(String::new());
        }
        changed.shared_sort();
        let mut output = "Unstaged changes after reset:\n".to_string();
        for file in changed {
            output.push_str(&format!("M\t{}\n", super::sanitize_git_output(&file)));
        }
        Ok(output)
    }

    /// The non-empty lines of a state file; none if it does not exist.
    async fn read_lines(&self, fs: &Arc<dyn FileSystem>, path: &Path) -> Result<Vec<String>> {
        if !fs.exists(path).await? {
            return Ok(Vec::new());
        }
        let content = fs.read_file(path).await?;
        Ok(String::from_utf8_lossy(&content)
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Format branch list output.
    ///
    /// Branch names are sanitized to strip control characters (TM-GIT-015).
    pub fn format_branch_list(&self, branches: &[Branch]) -> String {
        let mut output = String::new();
        for branch in branches {
            let name = super::sanitize_git_output(&branch.name);
            if branch.current {
                output.push_str(&format!("* {}\n", name));
            } else {
                output.push_str(&format!("  {}\n", name));
            }
        }
        output
    }

    // ==================== Inspection Commands ====================

    /// Show commit details.
    ///
    /// Supports: `git show` (latest commit) and `git show <hash>`.
    pub async fn show(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        target: Option<&str>,
    ) -> Result<String> {
        Self::own_git_dir(fs, repo_path).await?;
        let target = target.unwrap_or("HEAD");

        // <rev>:<path> would need the contents of that commit.
        if let Some((_, path)) = target.split_once(':') {
            Self::validate_repo_pathspec(path)?;
            return Err(Self::no_contents("show <rev>:<path>"));
        }

        // Show commit — find matching commit
        let entries = self.log(fs, repo_path, None).await?;
        if entries.is_empty() {
            return Err(Error::Internal(
                "fatal: bad default revision 'HEAD'".to_string(),
            ));
        }

        let entry = if target == "HEAD" {
            &entries[0]
        } else {
            entries
                .iter()
                .find(|e| e.hash.starts_with(target))
                .ok_or_else(|| Error::Internal(format!("fatal: bad object {}", target)))?
        };

        Ok(self.format_log(std::slice::from_ref(entry)))
    }

    /// List tracked files (git ls-files).
    pub async fn ls_files(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
    ) -> Result<Vec<String>> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        let tracked_path = vfs_join(&git_dir, "tracked");
        let mut files = Vec::new();
        if fs.exists(&tracked_path).await? {
            let content = fs.read_file(&tracked_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() {
                    files.push(line.to_string());
                }
            }
        }

        // Also include staged but not yet committed files
        let index_path = vfs_join(&git_dir, "index");
        if fs.exists(&index_path).await? {
            let content = fs.read_file(&index_path).await?;
            let content = String::from_utf8_lossy(&content);
            for line in content.lines() {
                if !line.is_empty() && !files.contains(&line.to_string()) {
                    files.push(line.to_string());
                }
            }
        }

        files.shared_sort();
        Ok(files)
    }

    /// Resolve refs and repo metadata (git rev-parse).
    ///
    /// Supports: `--show-toplevel`, `--git-dir`, `--is-inside-work-tree`,
    /// `--abbrev-ref HEAD`, `HEAD`, `<branch>`.
    pub async fn rev_parse(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        args: &[&str],
    ) -> Result<String> {
        let git_dir = vfs_join(repo_path, ".git");
        if !fs.exists(&git_dir).await? {
            return Err(Error::Internal(
                "fatal: not a git repository (or any parent up to mount point /)\n\
                 Stopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set)."
                    .to_string(),
            ));
        }

        let mut output = String::new();

        let mut i = 0;
        while i < args.len() {
            match args[i] {
                "--show-toplevel" => {
                    output.push_str(&format!("{}\n", repo_path.display()));
                }
                "--git-dir" => {
                    output.push_str(&format!("{}\n", git_dir.display()));
                }
                "--is-inside-work-tree" => {
                    output.push_str("true\n");
                }
                "--abbrev-ref" => {
                    i += 1;
                    if args.get(i) != Some(&"HEAD") {
                        return Err(Error::Internal(
                            "fatal: --abbrev-ref: only HEAD is supported".to_string(),
                        ));
                    }
                    {
                        let head_content = fs.read_file(&vfs_join(&git_dir, "HEAD")).await?;
                        let head = String::from_utf8_lossy(&head_content);
                        if let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") {
                            // Sanitize branch name from HEAD ref (TM-GIT-015)
                            output.push_str(&format!("{}\n", super::sanitize_git_output(branch)));
                        } else {
                            output.push_str(&format!(
                                "{}\n",
                                super::sanitize_git_output(head.trim())
                            ));
                        }
                    }
                }
                "HEAD" => {
                    // Resolve HEAD to commit hash
                    let head_content = fs.read_file(&vfs_join(&git_dir, "HEAD")).await?;
                    let head = String::from_utf8_lossy(&head_content);
                    if let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") {
                        Self::validate_ref_name(branch)?;
                        let ref_path = vfs_join(&vfs_join(&git_dir, "refs/heads"), branch);
                        if fs.exists(&ref_path).await? {
                            let hash = fs.read_file(&ref_path).await?;
                            // Sanitize hash read from ref file (TM-GIT-015)
                            output.push_str(&format!(
                                "{}\n",
                                super::sanitize_git_output(String::from_utf8_lossy(&hash).trim())
                            ));
                        } else {
                            return Err(Error::Internal(
                                "fatal: ambiguous argument 'HEAD': unknown revision".to_string(),
                            ));
                        }
                    } else {
                        output.push_str(&format!("{}\n", super::sanitize_git_output(head.trim())));
                    }
                }
                arg => {
                    // Try to resolve as a branch ref
                    Self::validate_ref_name(arg).map_err(|_| {
                        Error::Internal(format!(
                            "fatal: ambiguous argument '{}': unknown revision",
                            arg
                        ))
                    })?;
                    let ref_path = vfs_join(&vfs_join(&git_dir, "refs/heads"), arg);
                    if fs.exists(&ref_path).await? {
                        let hash = fs.read_file(&ref_path).await?;
                        // Sanitize hash read from ref file (TM-GIT-015)
                        output.push_str(&format!(
                            "{}\n",
                            super::sanitize_git_output(String::from_utf8_lossy(&hash).trim())
                        ));
                    } else {
                        return Err(Error::Internal(format!(
                            "fatal: ambiguous argument '{}': unknown revision",
                            arg
                        )));
                    }
                }
            }
            i += 1;
        }

        Ok(output)
    }

    /// Unstage files (`git restore --staged <file>`).
    ///
    /// Without `staged` it is an error: contents are not stored.
    pub async fn restore(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        paths: &[&str],
        staged: bool,
    ) -> Result<String> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        if !staged {
            return Err(Self::no_contents("restore"));
        }
        let known = self.ls_files(fs, repo_path).await?;
        let mut specs = Vec::new();
        for path in paths {
            let spec = Self::validate_repo_pathspec(path)?;
            if !known
                .iter()
                .any(|file| Self::tracked_file_matches_pathspec(file, &spec))
            {
                return Err(Error::Internal(format!(
                    "error: pathspec '{path}' did not match any file(s) known to git"
                )));
            }
            specs.push(spec);
        }
        // Unstage files (remove from index)
        let index_path = vfs_join(&git_dir, "index");
        let mut index = self.read_lines(fs, &index_path).await?;
        index.retain(|file| {
            !specs
                .iter()
                .any(|spec| Self::tracked_file_matches_pathspec(file, spec))
        });
        fs.write_file(&index_path, index.join("\n").as_bytes())
            .await?;
        Ok(String::new())
    }

    /// Find merge base between two refs (git merge-base).
    ///
    /// Simplified: history is one line, so it is the older of the two.
    pub async fn merge_base(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        ref1: &str,
        ref2: &str,
    ) -> Result<String> {
        let git_dir = Self::own_git_dir(fs, repo_path).await?;
        // Resolve refs to commit hashes
        let hash1 = self.resolve_ref(fs, &git_dir, ref1).await?;
        let hash2 = self.resolve_ref(fs, &git_dir, ref2).await?;

        // Load all commits
        let entries = self.log(fs, repo_path, None).await?;
        if entries.is_empty() {
            return Err(Error::Internal("fatal: no commits yet".to_string()));
        }

        // Find the older of the two refs — that's the merge base
        // (simplified linear history model)
        let pos1 = entries.iter().position(|e| e.hash.starts_with(&hash1));
        let pos2 = entries.iter().position(|e| e.hash.starts_with(&hash2));

        match (pos1, pos2) {
            (Some(p1), Some(p2)) => {
                let base_idx = p1.max(p2); // later in array = older commit
                Ok(format!("{}\n", entries[base_idx].hash))
            }
            (known, _) => Err(Error::Internal(format!(
                "fatal: Not a valid object name {}",
                if known.is_some() { ref2 } else { ref1 }
            ))),
        }
    }

    /// Search tracked file contents (git grep).
    pub async fn grep(
        &self,
        fs: &Arc<dyn FileSystem>,
        repo_path: &Path,
        pattern: &str,
        paths: &[&str],
    ) -> Result<String> {
        Self::own_git_dir(fs, repo_path).await?;
        let options = CompileOptions {
            syntax: Syntax::Basic,
            icase: false,
            word: false,
            line: false,
            null_data: false,
        };
        let (matcher, _) = compile(&[pattern.to_string()], &options)
            .map_err(|e| Error::Internal(format!("fatal: command line, '{pattern}': {e}")))?;

        // Search only tracked paths inside the repository. Explicit pathspecs
        // filter tracked files; they are never read directly from the VFS.
        // Also validate every entry from ls_files() because .git/tracked and
        // .git/index are writable inside the repo and could contain injected
        // paths like ../secret.txt that would otherwise escape the boundary.
        let tracked_files: Vec<String> = self
            .ls_files(fs, repo_path)
            .await?
            .into_iter()
            .filter(|f| Self::validate_repo_pathspec(f).is_ok())
            .collect();
        let files = if paths.is_empty() {
            tracked_files
        } else {
            let pathspecs = paths
                .iter()
                .map(|path| Self::validate_repo_pathspec(path))
                .collect::<Result<Vec<_>>>()?;
            tracked_files
                .into_iter()
                .filter(|file| {
                    pathspecs
                        .iter()
                        .any(|pathspec| Self::tracked_file_matches_pathspec(file, pathspec))
                })
                .collect()
        };

        let mut output = String::new();
        for file in &files {
            let file_path = vfs_join(repo_path, file);
            if !fs.exists(&file_path).await? {
                continue;
            }
            let content = fs.read_file(&file_path).await?;
            let content = String::from_utf8_lossy(&content);
            for (i, line) in content.lines().enumerate() {
                if matcher.is_match(line) {
                    // Sanitize file path and line content (TM-GIT-015)
                    output.push_str(&format!(
                        "{}:{}:{}\n",
                        super::sanitize_git_output(file),
                        i + 1,
                        super::sanitize_git_output(line)
                    ));
                }
            }
        }

        Ok(output)
    }

    /// Resolve a ref (branch name, HEAD, or hash) to a commit hash.
    async fn resolve_ref(
        &self,
        fs: &Arc<dyn FileSystem>,
        git_dir: &Path,
        refspec: &str,
    ) -> Result<String> {
        if refspec.is_empty() {
            return Err(Error::Internal("fatal: Not a valid object name".into()));
        }
        if refspec == "HEAD" {
            let head_content = fs.read_file(&vfs_join(git_dir, "HEAD")).await?;
            let head = String::from_utf8_lossy(&head_content);
            if let Some(branch) = head.trim().strip_prefix("ref: refs/heads/") {
                Self::validate_ref_name(branch)?;
                let ref_path = vfs_join(&vfs_join(git_dir, "refs/heads"), branch);
                if fs.exists(&ref_path).await? {
                    let hash = fs.read_file(&ref_path).await?;
                    return Ok(String::from_utf8_lossy(&hash).trim().to_string());
                }
            }
            return Ok(head.trim().to_string());
        }

        // Try as branch name. Invalid ref names cannot be resolved via the VFS.
        if Self::validate_ref_name(refspec).is_ok() {
            let ref_path = vfs_join(&vfs_join(git_dir, "refs/heads"), refspec);
            if fs.exists(&ref_path).await? {
                let hash = fs.read_file(&ref_path).await?;
                return Ok(String::from_utf8_lossy(&hash).trim().to_string());
            }
        } else if !refspec.chars().all(|ch| ch.is_ascii_hexdigit()) {
            return Err(Error::Internal(format!(
                "fatal: ambiguous argument '{}': unknown revision",
                refspec
            )));
        }

        // Assume hex-looking input is a commit hash or prefix.
        Ok(refspec.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::InMemoryFs;

    async fn create_test_fs() -> Arc<dyn FileSystem> {
        Arc::new(InMemoryFs::new())
    }

    #[tokio::test]
    async fn test_init_creates_git_directory() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new());

        let result = client.init(&fs, Path::new("/repo")).await.unwrap();
        assert!(result.contains("Initialized empty Git repository"));

        assert!(fs.exists(Path::new("/repo/.git")).await.unwrap());
        assert!(fs.exists(Path::new("/repo/.git/HEAD")).await.unwrap());
        assert!(fs.exists(Path::new("/repo/.git/config")).await.unwrap());
        assert!(fs.exists(Path::new("/repo/.git/objects")).await.unwrap());
        assert!(fs.exists(Path::new("/repo/.git/refs")).await.unwrap());
    }

    #[tokio::test]
    async fn test_init_reinitialize() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new());

        client.init(&fs, Path::new("/repo")).await.unwrap();
        let result = client.init(&fs, Path::new("/repo")).await.unwrap();
        assert!(result.contains("Reinitialized existing Git repository"));
    }

    #[tokio::test]
    async fn test_config_get_set() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new());

        client.init(&fs, Path::new("/repo")).await.unwrap();

        // Get existing config
        let name = client
            .config_get(&fs, Path::new("/repo"), "user.name")
            .await
            .unwrap();
        assert_eq!(name, Some("sandbox".to_string()));

        // Set new config
        client
            .config_set(&fs, Path::new("/repo"), "user.name", "Test User")
            .await
            .unwrap();

        let name = client
            .config_get(&fs, Path::new("/repo"), "user.name")
            .await
            .unwrap();
        assert_eq!(name, Some("Test User".to_string()));
    }

    #[tokio::test]
    async fn test_add_and_commit() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new());

        // Create repo and file
        fs.mkdir(Path::new("/repo"), true).await.unwrap();
        client.init(&fs, Path::new("/repo")).await.unwrap();
        fs.write_file(Path::new("/repo/test.txt"), b"hello")
            .await
            .unwrap();

        // Add file
        client
            .add(&fs, Path::new("/repo"), &["test.txt"])
            .await
            .unwrap();

        // Check status
        let status = client.status(&fs, Path::new("/repo")).await.unwrap();
        assert!(status.staged.contains(&"test.txt".to_string()));

        // Commit
        let result = client
            .commit(
                &fs,
                Path::new("/repo"),
                "Initial commit",
                chrono::DateTime::UNIX_EPOCH,
            )
            .await
            .unwrap();
        assert!(result.contains("[master"));
        assert!(result.contains("Initial commit"));

        // Check log
        let log = client.log(&fs, Path::new("/repo"), None).await.unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].message, "Initial commit");
    }

    #[tokio::test]
    async fn test_status_untracked_files() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new());

        fs.mkdir(Path::new("/repo"), true).await.unwrap();
        client.init(&fs, Path::new("/repo")).await.unwrap();
        fs.write_file(Path::new("/repo/file1.txt"), b"content1")
            .await
            .unwrap();
        fs.write_file(Path::new("/repo/file2.txt"), b"content2")
            .await
            .unwrap();

        let status = client.status(&fs, Path::new("/repo")).await.unwrap();
        assert!(status.untracked.contains(&"file1.txt".to_string()));
        assert!(status.untracked.contains(&"file2.txt".to_string()));
        assert!(status.staged.is_empty());
    }

    #[tokio::test]
    async fn test_author_from_config() {
        let fs = create_test_fs().await;
        let client = GitClient::new(GitConfig::new().author("Custom Author", "custom@example.com"));

        fs.mkdir(Path::new("/repo"), true).await.unwrap();
        client.init(&fs, Path::new("/repo")).await.unwrap();

        let name = client
            .config_get(&fs, Path::new("/repo"), "user.name")
            .await
            .unwrap();
        assert_eq!(name, Some("Custom Author".to_string()));

        let email = client
            .config_get(&fs, Path::new("/repo"), "user.email")
            .await
            .unwrap();
        assert_eq!(email, Some("custom@example.com".to_string()));
    }

    // Issue #423: branch name path injection
    #[test]
    fn test_validate_ref_name_blocks_traversal() {
        assert!(GitClient::validate_ref_name("../../config").is_err());
        assert!(GitClient::validate_ref_name("..").is_err());
        assert!(GitClient::validate_ref_name("foo/../bar").is_err());
    }

    #[test]
    fn test_validate_ref_name_blocks_invalid() {
        assert!(GitClient::validate_ref_name("").is_err());
        assert!(GitClient::validate_ref_name(".hidden").is_err());
        assert!(GitClient::validate_ref_name("branch.lock").is_err());
        assert!(GitClient::validate_ref_name("-dash").is_err());
        assert!(GitClient::validate_ref_name("has space").is_err());
        assert!(GitClient::validate_ref_name("has\x00null").is_err());
    }

    #[test]
    fn test_validate_ref_name_allows_valid() {
        assert!(GitClient::validate_ref_name("main").is_ok());
        assert!(GitClient::validate_ref_name("feature/branch").is_ok());
        assert!(GitClient::validate_ref_name("fix-123").is_ok());
        assert!(GitClient::validate_ref_name("v1.0").is_ok());
    }

    #[tokio::test]
    async fn test_branch_create_rejects_traversal() {
        let fs: Arc<dyn crate::fs::FileSystem> = Arc::new(crate::fs::InMemoryFs::new());
        let client = GitClient::new(GitConfig::new());

        // Validation happens before any repo checks, so no init needed
        let result = client
            .branch_create(&fs, Path::new("/repo"), "../../config")
            .await;
        assert!(result.is_err(), "path traversal branch name should fail");
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains("path traversal"),
            "error should mention path traversal, got: {err}"
        );
    }
}
