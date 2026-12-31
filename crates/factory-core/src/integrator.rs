use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::config::{IntegrationMode, IntegrationSettings};
use crate::error::{FactoryError, Result};
use crate::git;
use crate::model::WorkItem;
use crate::sandbox::SandboxHandle;
use crate::verifier::Verifier;

#[derive(Debug, Clone)]
pub struct IntegrationOutcome {
    pub merged: bool,
    pub branch: String,
    pub summary: String,
}

/// The Integrator primitive: converges verified parallel work back onto the target branch.
#[async_trait]
pub trait Integrator: Send + Sync {
    async fn integrate(
        &self,
        task: &WorkItem,
        handle: &SandboxHandle,
        verifier: &dyn Verifier,
    ) -> Result<IntegrationOutcome>;
}

/// Serialized local git integrator (merge queue) supporting rebase, post-rebase re-verification,
/// and either `LocalMerge` or `BranchOnly` modes.
pub struct GitIntegrator {
    repo_root: PathBuf,
    settings: IntegrationSettings,
    /// Serializes concurrent merges onto the mainline branch.
    merge_lock: Arc<Mutex<()>>,
}

impl GitIntegrator {
    pub fn new(repo_root: PathBuf, settings: IntegrationSettings) -> Self {
        Self {
            repo_root,
            settings,
            merge_lock: Arc::new(Mutex::new(())),
        }
    }
}

#[async_trait]
impl Integrator for GitIntegrator {
    async fn integrate(
        &self,
        task: &WorkItem,
        handle: &SandboxHandle,
        verifier: &dyn Verifier,
    ) -> Result<IntegrationOutcome> {
        let _guard = self.merge_lock.lock().await;

        // Ensure all changes in worktree are committed with a clean Conventional Commit message
        git::commit_all_if_dirty(
            &handle.workdir,
            &git::format_conventional_commit(&task.title),
        )
        .await?;

        let ahead = git::commits_ahead(&handle.workdir, &task.base_branch).await?;
        if ahead == 0 {
            return Ok(IntegrationOutcome {
                merged: false,
                branch: handle.branch.clone(),
                summary: format!(
                    "no changes ahead of `{}`; nothing to integrate",
                    task.base_branch
                ),
            });
        }

        // Rebase onto latest base branch if configured
        let mut rebased = false;
        if self.settings.rebase {
            if let Err(e) = git::run_git(&handle.workdir, &["rebase", &task.base_branch]).await {
                let _ = git::run_git(&handle.workdir, &["rebase", "--abort"]).await;
                return Err(FactoryError::Integration(format!(
                    "rebase onto `{}` failed: {e}",
                    task.base_branch
                )));
            }
            rebased = true;
        }

        // Re-verify after rebase to prevent semantic merge regressions
        if rebased && self.settings.reverify_after_rebase {
            let report = verifier.verify(&handle.workdir, task).await?;
            if !report.passed {
                return Err(FactoryError::Integration(format!(
                    "post-rebase verification failed:\n{}",
                    report.format_feedback(4000)
                )));
            }
        }

        match self.settings.mode {
            IntegrationMode::BranchOnly => Ok(IntegrationOutcome {
                merged: false,
                branch: handle.branch.clone(),
                summary: format!(
                    "verified branch `{}` is ready ({} commit(s) ahead of `{}`)",
                    handle.branch, ahead, task.base_branch
                ),
            }),
            IntegrationMode::LocalMerge => {
                if git::has_tracked_dirty_changes(&self.repo_root).await? {
                    return Err(FactoryError::Integration(format!(
                        "main repository {} has uncommitted tracked changes; commit or stash them before local merge",
                        self.repo_root.display()
                    )));
                }

                let prev_branch = git::current_branch(&self.repo_root).await?;
                if prev_branch != task.base_branch {
                    git::run_git(&self.repo_root, &["checkout", &task.base_branch]).await?;
                }

                // Prefer fast-forward merge when rebased; fall back to standard merge commit.
                let merge_res = if self.settings.rebase {
                    git::run_git(&self.repo_root, &["merge", "--ff-only", &handle.branch]).await
                } else {
                    git::run_git(
                        &self.repo_root,
                        &[
                            "merge",
                            "--no-edit",
                            "-m",
                            &git::format_conventional_commit(&task.title),
                            &handle.branch,
                        ],
                    )
                    .await
                };

                if let Err(e) = merge_res {
                    let _ = git::run_git(&self.repo_root, &["merge", "--abort"]).await;
                    if prev_branch != task.base_branch {
                        let _ = git::run_git(&self.repo_root, &["checkout", &prev_branch]).await;
                    }
                    return Err(FactoryError::Integration(format!(
                        "merge of `{}` into `{}` failed: {e}",
                        handle.branch, task.base_branch
                    )));
                }

                if prev_branch != task.base_branch {
                    let _ = git::run_git(&self.repo_root, &["checkout", &prev_branch]).await;
                }

                Ok(IntegrationOutcome {
                    merged: true,
                    branch: handle.branch.clone(),
                    summary: format!(
                        "merged `{}` into `{}` ({} commit(s))",
                        handle.branch, task.base_branch, ahead
                    ),
                })
            }
        }
    }
}
