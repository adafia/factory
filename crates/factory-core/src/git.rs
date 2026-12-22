use std::path::Path;

use tokio::process::Command;

use crate::error::{FactoryError, Result};

#[derive(Debug, Clone)]
pub struct GitOutput {
    pub stdout: String,
    pub stderr: String,
}

pub async fn run_git(cwd: &Path, args: &[&str]) -> Result<GitOutput> {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .await?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    if !output.status.success() {
        return Err(FactoryError::Git(format!(
            "git {} failed (exit {:?}): {}",
            args.join(" "),
            output.status.code(),
            stderr.trim()
        )));
    }

    Ok(GitOutput { stdout, stderr })
}

pub async fn current_branch(repo_root: &Path) -> Result<String> {
    let out = run_git(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
    Ok(out.stdout.trim().to_string())
}

pub async fn branch_exists(repo_root: &Path, branch: &str) -> Result<bool> {
    let status = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo_root)
        .status()
        .await?;
    Ok(status.success())
}

pub async fn has_uncommitted_changes(dir: &Path) -> Result<bool> {
    let out = run_git(dir, &["status", "--porcelain"]).await?;
    Ok(!out.stdout.trim().is_empty())
}

pub async fn has_tracked_dirty_changes(dir: &Path) -> Result<bool> {
    let out = run_git(dir, &["status", "--porcelain", "--untracked-files=no"]).await?;
    Ok(!out.stdout.trim().is_empty())
}

/// Stages and commits any uncommitted worker edits inside a task worktree so
/// verification, diffing, rebasing, and merging operate on clean git commits.
pub async fn commit_all_if_dirty(worktree: &Path, message: &str) -> Result<bool> {
    if !has_uncommitted_changes(worktree).await? {
        return Ok(false);
    }
    run_git(worktree, &["add", "-A"]).await?;
    run_git(worktree, &["commit", "-m", message]).await?;
    Ok(true)
}

pub async fn diff_against_base(worktree: &Path, base_branch: &str) -> Result<String> {
    let out = run_git(worktree, &["diff", &format!("{base_branch}...HEAD")]).await?;
    Ok(out.stdout)
}

pub async fn diff_stat(worktree: &Path, base_branch: &str) -> Result<String> {
    let out = run_git(
        worktree,
        &["diff", "--stat", &format!("{base_branch}...HEAD")],
    )
    .await?;
    Ok(out.stdout)
}

pub async fn commits_ahead(worktree: &Path, base_branch: &str) -> Result<usize> {
    let out = run_git(
        worktree,
        &["rev-list", "--count", &format!("{base_branch}..HEAD")],
    )
    .await?;
    Ok(out.stdout.trim().parse::<usize>().unwrap_or(0))
}
