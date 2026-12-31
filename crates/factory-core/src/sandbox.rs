use std::path::{Path, PathBuf};

use async_trait::async_trait;

use crate::config::FactoryConfig;
use crate::error::{FactoryError, Result};
use crate::git;
use crate::model::WorkItem;
use crate::spec::validate_task_id;

/// Handle to an active isolated execution environment.
#[derive(Debug, Clone)]
pub struct SandboxHandle {
    pub task_id: String,
    pub workdir: PathBuf,
    pub branch: String,
}

/// The Sandbox primitive: provides isolated, reproducible execution environments.
#[async_trait]
pub trait Sandbox: Send + Sync {
    async fn prepare(&self, task: &WorkItem) -> Result<SandboxHandle>;
    async fn diff(&self, handle: &SandboxHandle, base_branch: &str) -> Result<String>;
    async fn cleanup(&self, handle: &SandboxHandle, delete_branch: bool) -> Result<()>;
}

/// Local git-worktree implementation of `Sandbox`.
pub struct GitWorktreeSandbox {
    repo_root: PathBuf,
    worktrees_dir: PathBuf,
    branch_prefix: String,
}

impl GitWorktreeSandbox {
    pub fn new(repo_root: PathBuf, cfg: &FactoryConfig) -> Self {
        Self {
            worktrees_dir: cfg.worktrees_dir(&repo_root),
            branch_prefix: cfg.integration.branch_prefix.clone(),
            repo_root,
        }
    }

    pub fn branch_name_for(&self, task_id: &str) -> String {
        format!("{}{}", self.branch_prefix, task_id)
    }

    pub fn worktree_path_for(&self, task_id: &str) -> PathBuf {
        self.worktrees_dir.join(task_id)
    }
}

#[async_trait]
impl Sandbox for GitWorktreeSandbox {
    async fn prepare(&self, task: &WorkItem) -> Result<SandboxHandle> {
        validate_task_id(&task.id)?;
        std::fs::create_dir_all(&self.worktrees_dir)?;

        let branch = task
            .branch_name
            .clone()
            .unwrap_or_else(|| self.branch_name_for(&task.id));
        let workdir = task
            .worktree_path
            .clone()
            .unwrap_or_else(|| self.worktree_path_for(&task.id));

        // Ensure base branch exists
        if !git::branch_exists(&self.repo_root, &task.base_branch).await? {
            return Err(FactoryError::Sandbox(format!(
                "base branch `{}` does not exist in {}",
                task.base_branch,
                self.repo_root.display()
            )));
        }

        if workdir.exists() {
            // Reuse existing worktree on retries so the worker builds on prior progress.
            // Verify it's a valid git worktree.
            if workdir.join(".git").exists() {
                return Ok(SandboxHandle {
                    task_id: task.id.clone(),
                    workdir,
                    branch,
                });
            }
            std::fs::remove_dir_all(&workdir)?;
        }

        let workdir_str = workdir
            .to_str()
            .ok_or_else(|| FactoryError::Sandbox("invalid worktree path".to_string()))?;

        if git::branch_exists(&self.repo_root, &branch).await? {
            git::run_git(&self.repo_root, &["worktree", "add", workdir_str, &branch]).await?;
        } else {
            git::run_git(
                &self.repo_root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &branch,
                    workdir_str,
                    &task.base_branch,
                ],
            )
            .await?;
        }

        Ok(SandboxHandle {
            task_id: task.id.clone(),
            workdir,
            branch,
        })
    }

    async fn diff(&self, handle: &SandboxHandle, base_branch: &str) -> Result<String> {
        if !handle.workdir.exists() {
            // Fall back to branch diff from repo_root if worktree was cleaned up
            if git::branch_exists(&self.repo_root, &handle.branch).await? {
                let out = git::run_git(
                    &self.repo_root,
                    &["diff", &format!("{base_branch}...{}", handle.branch)],
                )
                .await?;
                return Ok(out.stdout);
            }
            return Err(FactoryError::Sandbox(format!(
                "sandbox workdir {} no longer exists",
                handle.workdir.display()
            )));
        }

        // Include both committed and uncommitted changes
        let mut combined = git::diff_against_base(&handle.workdir, base_branch).await?;
        let unstaged = git::run_git(&handle.workdir, &["diff"]).await?.stdout;
        if !unstaged.trim().is_empty() {
            if !combined.is_empty() {
                combined.push('\n');
            }
            combined.push_str(&unstaged);
        }
        Ok(combined)
    }

    async fn cleanup(&self, handle: &SandboxHandle, delete_branch: bool) -> Result<()> {
        if handle.workdir.exists() {
            let path_str = handle.workdir.to_string_lossy().to_string();
            let _ = git::run_git(
                &self.repo_root,
                &["worktree", "remove", "--force", &path_str],
            )
            .await;
            if handle.workdir.exists() {
                let _ = std::fs::remove_dir_all(&handle.workdir);
            }
        }
        let _ = git::run_git(&self.repo_root, &["worktree", "prune"]).await;

        if delete_branch && git::branch_exists(&self.repo_root, &handle.branch).await? {
            let _ = git::run_git(&self.repo_root, &["branch", "-D", &handle.branch]).await;
        }
        Ok(())
    }
}

pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(stripped);
            }
        }
    }
    path
}

pub fn discover_repo_root(start: &Path) -> Result<PathBuf> {
    let mut cur = strip_windows_verbatim(start.canonicalize()?);
    loop {
        if cur.join(".git").exists() {
            return Ok(cur);
        }
        match cur.parent() {
            Some(parent) => cur = parent.to_path_buf(),
            None => {
                return Err(FactoryError::Git(format!(
                    "not inside a git repository: {}",
                    start.display()
                )));
            }
        }
    }
}
