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

const CONVENTIONAL_TYPES: &[&str] = &[
    "feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert",
];

/// Formats a task title as a clean Conventional Commit subject line without custom tool prefixes.
///
/// If `title` already begins with a standard Conventional Commit prefix (e.g. `fix(auth): ...`,
/// `feat!: ...`, `docs: ...`), it is preserved as-is. Otherwise it is formatted as `feat: <summary>`.
pub fn format_conventional_commit(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return "chore: update workspace".to_string();
    }
    if has_conventional_prefix(trimmed) {
        return trimmed.to_string();
    }

    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return "chore: update workspace".to_string();
    };
    let rest = chars.as_str();
    let second_is_upper = rest.chars().next().is_some_and(|c| c.is_ascii_uppercase());

    if first.is_ascii_uppercase() && !second_is_upper {
        format!("feat: {}{}", first.to_ascii_lowercase(), rest)
    } else {
        format!("feat: {trimmed}")
    }
}

fn has_conventional_prefix(subject: &str) -> bool {
    let Some((prefix, _rest)) = subject.split_once(": ") else {
        return false;
    };
    let prefix = prefix.strip_suffix('!').unwrap_or(prefix);
    let kind = match prefix.split_once('(') {
        Some((k, scope_with_close)) => {
            if !scope_with_close.ends_with(')') || scope_with_close.len() <= 1 {
                return false;
            }
            k
        }
        None => prefix,
    };
    CONVENTIONAL_TYPES.contains(&kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_conventional_commit_subjects_naturally() {
        assert_eq!(
            format_conventional_commit("Add health endpoint"),
            "feat: add health endpoint"
        );
        assert_eq!(
            format_conventional_commit("API client retry logic"),
            "feat: API client retry logic"
        );
        assert_eq!(
            format_conventional_commit("fix(auth): handle expired tokens"),
            "fix(auth): handle expired tokens"
        );
        assert_eq!(
            format_conventional_commit("refactor!: drop legacy parser"),
            "refactor!: drop legacy parser"
        );
        assert_eq!(
            format_conventional_commit("docs: update README"),
            "docs: update README"
        );
    }
}
