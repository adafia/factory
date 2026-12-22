use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::process::Command;

use crate::config::{CheckSpec, FactoryConfig};
use crate::error::Result;
use crate::model::{CheckResult, CheckTier, VerificationReport, WorkItem};
use crate::process::{CommandRunOutcome, run_command_with_timeout};

/// The Verification Oracle primitive: evaluates candidate changes independently of the worker.
#[async_trait]
pub trait Verifier: Send + Sync {
    async fn verify(&self, workdir: &Path, task: &WorkItem) -> Result<VerificationReport>;
}

/// Two-tier shell verifier:
/// 1. Repo checks (configured in `factory.toml`)
/// 2. Holdout checks (configured globally or per-task, with `$FACTORY_HOLDOUT_DIR` injected)
pub struct ShellVerifier {
    repo_checks: Vec<CheckSpec>,
    global_holdout_checks: Vec<CheckSpec>,
    holdout_dir: PathBuf,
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
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &spec.command])
            .current_dir(workdir)
            .env("FACTORY_TASK_ID", task_id);

        if tier == CheckTier::Holdout {
            cmd.env("FACTORY_HOLDOUT_DIR", &self.holdout_dir);
        } else {
            cmd.env_remove("FACTORY_HOLDOUT_DIR");
        }

        let start = Instant::now();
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
