use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use crate::config::{CheckSpec, FactoryConfig, HoldoutOverlay};
use crate::error::Result;
use crate::model::{CheckResult, CheckTier, VerificationReport, WorkItem};
use crate::process::{CommandRunOutcome, run_command_with_timeout, shell_command};

/// The Verification Oracle primitive: evaluates candidate changes independently of the worker.
#[async_trait]
pub trait Verifier: Send + Sync {
    async fn verify(&self, workdir: &Path, task: &WorkItem) -> Result<VerificationReport>;
}

/// Two-tier shell verifier:
/// 1. Repo checks (configured in `factory.toml`)
/// 2. Holdout checks (configured globally or per-task, with `$FACTORY_HOLDOUT_DIR` injected
///    and optional temporary `overlay_files` mounted into the worktree for native test runners)
pub struct ShellVerifier {
    repo_checks: Vec<CheckSpec>,
    global_holdout_checks: Vec<CheckSpec>,
    holdout_dir: PathBuf,
}

/// RAII guard that removes overlaid holdout files and any newly created parent directories
/// as soon as a Tier 2 holdout check finishes (even on timeout, error, or panic).
struct OverlayGuard {
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
}

impl OverlayGuard {
    fn mount(
        holdout_dir: &Path,
        workdir: &Path,
        overlays: &[HoldoutOverlay],
    ) -> std::result::Result<Self, String> {
        let mut guard = Self {
            created_files: Vec::new(),
            created_dirs: Vec::new(),
        };

        for overlay in overlays {
            validate_relative_overlay_path(&overlay.source, "overlay source")?;
            validate_relative_overlay_path(&overlay.target, "overlay target")?;

            let src = holdout_dir.join(&overlay.source);
            if !src.is_file() {
                return Err(format!(
                    "holdout overlay source does not exist: {}",
                    src.display()
                ));
            }

            let dst = workdir.join(&overlay.target);
            if dst.exists() {
                return Err(format!(
                    "refusing to overwrite existing worktree file with holdout overlay: {}",
                    overlay.target
                ));
            }

            if let Some(parent) = dst.parent() {
                guard.create_missing_dirs(workdir, parent)?;
            }

            std::fs::copy(&src, &dst).map_err(|e| {
                format!(
                    "failed to copy holdout overlay {} -> {}: {e}",
                    src.display(),
                    dst.display()
                )
            })?;
            guard.created_files.push(dst);
        }

        Ok(guard)
    }

    fn create_missing_dirs(
        &mut self,
        workdir: &Path,
        target_dir: &Path,
    ) -> std::result::Result<(), String> {
        let mut to_create = Vec::new();
        let mut cur = target_dir;
        while cur != workdir && !cur.exists() {
            to_create.push(cur.to_path_buf());
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
        to_create.reverse();
        for dir in to_create {
            std::fs::create_dir(&dir)
                .map_err(|e| format!("failed to create overlay dir {}: {e}", dir.display()))?;
            self.created_dirs.push(dir);
        }
        Ok(())
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        for file in self.created_files.iter().rev() {
            let _ = std::fs::remove_file(file);
        }
        for dir in self.created_dirs.iter().rev() {
            // Only removes empty directories we created; never deletes pre-existing dirs.
            let _ = std::fs::remove_dir(dir);
        }
    }
}

pub(crate) fn validate_relative_overlay_path(
    rel: &str,
    label: &str,
) -> std::result::Result<(), String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} must not be empty"));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(format!("{label} must be relative, got `{rel}`"));
    }
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{label} contains forbidden path traversal component in `{rel}`"
                ));
            }
        }
    }
    Ok(())
}

impl ShellVerifier {
    pub fn new(repo_root: &Path, cfg: &FactoryConfig) -> Self {
        Self {
            repo_checks: cfg.verification.checks.clone(),
            global_holdout_checks: cfg.verification.holdout_checks.clone(),
            holdout_dir: cfg.holdout_dir(repo_root),
        }
    }

    async fn run_check(
        &self,
        workdir: &Path,
        task_id: &str,
        spec: &CheckSpec,
        tier: CheckTier,
    ) -> CheckResult {
        let start = Instant::now();

        let _overlay_guard = if tier == CheckTier::Holdout && !spec.overlay_files.is_empty() {
            match OverlayGuard::mount(&self.holdout_dir, workdir, &spec.overlay_files) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    return CheckResult {
                        name: spec.name.clone(),
                        tier,
                        command: spec.command.clone(),
                        passed: false,
                        exit_code: None,
                        stdout: String::new(),
                        stderr: err,
                        duration_ms: start.elapsed().as_millis() as u64,
                    };
                }
            }
        } else {
            None
        };

        let mut cmd = shell_command(&spec.command);
        cmd.current_dir(workdir).env("FACTORY_TASK_ID", task_id);

        if tier == CheckTier::Holdout {
            cmd.env("FACTORY_HOLDOUT_DIR", &self.holdout_dir);
        } else {
            cmd.env_remove("FACTORY_HOLDOUT_DIR");
        }

        let timeout = Duration::from_secs(spec.timeout_secs);

        match run_command_with_timeout(&mut cmd, timeout).await {
            Ok(CommandRunOutcome::Completed(output)) => CheckResult {
                name: spec.name.clone(),
                tier,
                command: spec.command.clone(),
                passed: output.status.success(),
                exit_code: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).to_string(),
                stderr: String::from_utf8_lossy(&output.stderr).to_string(),
                duration_ms: start.elapsed().as_millis() as u64,
            },
            Err(e) => CheckResult {
                name: spec.name.clone(),
                tier,
                command: spec.command.clone(),
                passed: false,
                exit_code: None,
                stdout: String::new(),
                stderr: format!("failed to run check `{}`: {e}", spec.name),
                duration_ms: start.elapsed().as_millis() as u64,
            },
            Ok(CommandRunOutcome::TimedOut) => CheckResult {
                name: spec.name.clone(),
                tier,
                command: spec.command.clone(),
                passed: false,
                exit_code: None,
                stdout: String::new(),
                stderr: format!(
                    "check `{}` timed out after {}s",
                    spec.name, spec.timeout_secs
                ),
                duration_ms: start.elapsed().as_millis() as u64,
            },
        }
    }
}

#[async_trait]
impl Verifier for ShellVerifier {
    async fn verify(&self, workdir: &Path, task: &WorkItem) -> Result<VerificationReport> {
        let mut results = Vec::new();
        let mut all_passed = true;

        // Tier 1: Repo checks
        for check in &self.repo_checks {
            let res = self
                .run_check(workdir, &task.id, check, CheckTier::Repo)
                .await;
            if !res.passed {
                all_passed = false;
            }
            results.push(res);
        }

        // Tier 2: Holdout checks (global + task-specific)
        for check in self
            .global_holdout_checks
            .iter()
            .chain(task.holdout_checks.iter())
        {
            let res = self
                .run_check(workdir, &task.id, check, CheckTier::Holdout)
                .await;
            if !res.passed {
                all_passed = false;
            }
            results.push(res);
        }

        Ok(VerificationReport {
            passed: all_passed,
            results,
        })
    }
}
