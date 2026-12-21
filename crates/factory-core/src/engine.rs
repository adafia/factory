use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;

use crate::config::{FactoryConfig, IntegrationMode};
use crate::context::ContextAssembler;
use crate::error::{FactoryError, Result};
use crate::git;
use crate::integrator::{GitIntegrator, Integrator};
use crate::model::{AttemptRecord, AttemptStatus, FactoryEvent, TaskStatus, WorkItem};
use crate::sandbox::{GitWorktreeSandbox, Sandbox, SandboxHandle};
use crate::spec::{WorkSpec, validate_task_id};
use crate::store::SqliteStore;
use crate::verifier::{ShellVerifier, Verifier};
use crate::worker::{CliWorker, Worker, WorkerRequest};

/// The Orchestrator primitive: coordinates the end-to-end closed loop across all primitives.
#[derive(Clone)]
pub struct FactoryEngine {
    repo_root: PathBuf,
    config: FactoryConfig,
    store: SqliteStore,
    context: Arc<ContextAssembler>,
    sandbox: Arc<dyn Sandbox>,
    verifier: Arc<dyn Verifier>,
    integrator: Arc<dyn Integrator>,
}

impl FactoryEngine {
    pub fn open(repo_root: PathBuf) -> Result<Self> {
        let config = FactoryConfig::load_from_repo(&repo_root)?;
        Self::from_config(repo_root, config)
    }

    pub fn from_config(repo_root: PathBuf, config: FactoryConfig) -> Result<Self> {
        let store = SqliteStore::open(&config.db_path(&repo_root))?;
        let context = Arc::new(ContextAssembler::new(config.context.clone()));
        let sandbox: Arc<dyn Sandbox> =
            Arc::new(GitWorktreeSandbox::new(repo_root.clone(), &config));
        let verifier: Arc<dyn Verifier> = Arc::new(ShellVerifier::new(&repo_root, &config));
        let integrator: Arc<dyn Integrator> = Arc::new(GitIntegrator::new(
            repo_root.clone(),
            config.integration.clone(),
        ));

        Ok(Self {
            repo_root,
            config,
            store,
            context,
            sandbox,
            verifier,
            integrator,
        })
    }

    pub fn with_verifier(mut self, verifier: Arc<dyn Verifier>) -> Self {
        self.verifier = verifier;
        self
    }

    pub fn with_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        self.sandbox = sandbox;
        self
    }

    pub fn with_integrator(mut self, integrator: Arc<dyn Integrator>) -> Self {
        self.integrator = integrator;
        self
    }

    pub fn config(&self) -> &FactoryConfig {
        &self.config
    }

    pub fn store(&self) -> &SqliteStore {
        &self.store
    }

    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// Runs preflight diagnostics against a repository without requiring a valid `factory.toml`.
    pub async fn doctor(repo_root: &Path) -> crate::doctor::DoctorReport {
        crate::doctor::run_doctor(repo_root).await
    }

    /// Initializes `factory.toml` and `.factory/` directories inside a git repository.
    pub async fn init_repo(repo_root: &Path, force: bool) -> Result<PathBuf> {
        let cfg_path = repo_root.join(crate::config::DEFAULT_CONFIG_FILENAME);
        if cfg_path.exists() && !force {
            return Err(FactoryError::Config(format!(
                "{} already exists (pass --force to overwrite)",
                cfg_path.display()
            )));
        }

        let detected_branch = git::current_branch(repo_root)
            .await
            .ok()
            .filter(|b| !b.is_empty() && b != "HEAD")
            .unwrap_or_else(|| "main".to_string());

        let sample = FactoryConfig::sample_toml().replace(
            "base_branch = \"main\"",
            &format!("base_branch = \"{detected_branch}\""),
        );
        std::fs::write(&cfg_path, sample)?;

        let cfg = FactoryConfig::load_from_repo(repo_root)?;
        std::fs::create_dir_all(cfg.worktrees_dir(repo_root))?;
        std::fs::create_dir_all(cfg.logs_dir(repo_root))?;
        std::fs::create_dir_all(cfg.holdout_dir(repo_root))?;
        let _ = SqliteStore::open(&cfg.db_path(repo_root))?;

        Ok(cfg_path)
    }

    pub fn enqueue(&self, spec: WorkSpec) -> Result<WorkItem> {
        let item = spec.try_into_work_item(&self.config)?;
        validate_task_id(&item.id)?;
        self.store.insert_task(&item)?;
        self.store.record_event(
            &item.id,
            None,
            "task.queued",
            &format!("Enqueued task `{}`: {}", item.id, item.title),
            None,
        )?;
        Ok(item)
    }

    pub fn list_tasks(&self) -> Result<Vec<WorkItem>> {
        self.store.list_tasks()
    }

    pub fn get_task(&self, task_id: &str) -> Result<WorkItem> {
        self.store.get_task(task_id)
    }

    pub fn list_attempts(&self, task_id: &str) -> Result<Vec<AttemptRecord>> {
        self.store.list_attempts(task_id)
    }

    pub fn list_events(&self, task_id: &str) -> Result<Vec<FactoryEvent>> {
        self.store.list_events(task_id)
    }

    pub async fn diff(&self, task_id: &str) -> Result<String> {
        let task = self.store.get_task(task_id)?;
        let handle = self.sandbox_handle_for(&task)?;
        self.sandbox.diff(&handle, &task.base_branch).await
    }

    /// Runs a single task through the full loop:
    /// Sandbox -> Context -> Worker -> Verification -> (Human Gate) -> Integrator.
    pub async fn run_task(&self, task_id: &str) -> Result<WorkItem> {
        let task = self.store.get_task(task_id)?;
        if !matches!(task.status, TaskStatus::Queued | TaskStatus::Preparing) {
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: task.status.to_string(),
                to: TaskStatus::Preparing.to_string(),
            });
        }

        // Verify dependencies are satisfied
        if !task.depends_on.is_empty() {
            let all = self.store.list_tasks()?;
            let done_ids: HashSet<&str> = all
                .iter()
                .filter(|t| t.status == TaskStatus::Done)
                .map(|t| t.id.as_str())
                .collect();
            let unmet: Vec<&String> = task
                .depends_on
                .iter()
                .filter(|d| !done_ids.contains(d.as_str()))
                .collect();
            if !unmet.is_empty() {
                return Err(FactoryError::InvalidTransition {
                    task_id: task.id,
                    from: task.status.to_string(),
                    to: format!(
                        "blocked on dependencies: {}",
                        unmet
                            .iter()
                            .map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        }

        self.execute_claimed_task(task_id).await
    }

    /// Drains all runnable tasks in dependency order with bounded concurrency.
    pub async fn drain_queue(&self, concurrency: usize) -> Result<Vec<WorkItem>> {
        let concurrency = concurrency.max(1);
        let recovered = self.store.recover_interrupted_tasks()?;
        if recovered > 0 {
            self.store.record_event(
                "_engine",
                None,
                "engine.recover",
                &format!("Recovered {recovered} interrupted task(s) back to queued"),
                None,
            )?;
        }

        let mut join_set: JoinSet<(String, Result<WorkItem>)> = JoinSet::new();
        let mut completed = Vec::new();

        loop {
            let available = concurrency.saturating_sub(join_set.len());
            if available > 0 {
                let claimed = self.store.claim_runnable_tasks(available)?;
                for task in claimed {
                    let engine = self.clone();
                    let id = task.id.clone();
                    join_set.spawn(async move {
                        let res = engine.execute_claimed_task(&id).await;
                        (id, res)
                    });
                }
            }

            if join_set.is_empty() {
                break;
            }

            if let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok((_, Ok(item))) => completed.push(item),
                    Ok((id, Err(e))) => {
                        let _ = self.store.update_task_status(&id, TaskStatus::Failed);
                        let _ = self.store.record_event(
                            &id,
                            None,
                            "task.error",
                            &format!("Unhandled execution error: {e}"),
                            None,
                        );
                        if let Ok(item) = self.store.get_task(&id) {
                            completed.push(item);
                        }
                    }
                    Err(join_err) => {
                        return Err(FactoryError::Worker(format!(
                            "worker task panicked: {join_err}"
                        )));
                    }
                }
            }
        }

        Ok(completed)
    }

    /// Runs a continuous daemon loop dispatching runnable tasks until `shutdown` resolves.
    pub async fn watch<F>(&self, concurrency: usize, poll_interval: Duration, shutdown: F) -> Result<()>
    where
        F: Future<Output = ()>,
    {
        let concurrency = concurrency.max(1);
        let _ = self.store.recover_interrupted_tasks()?;
        let mut join_set: JoinSet<(String, Result<WorkItem>)> = JoinSet::new();
        tokio::pin!(shutdown);

        loop {
            let available = concurrency.saturating_sub(join_set.len());
            if available > 0 {
                let claimed = self.store.claim_runnable_tasks(available)?;
                for task in claimed {
                    let engine = self.clone();
                    let id = task.id.clone();
                    join_set.spawn(async move {
                        let res = engine.execute_claimed_task(&id).await;
                        (id, res)
                    });
                }
            }

            tokio::select! {
                _ = &mut shutdown => {
                    break;
                }
                Some(joined) = join_set.join_next(), if !join_set.is_empty() => {
                    if let Ok((id, Err(e))) = joined {
                        let _ = self.store.update_task_status(&id, TaskStatus::Failed);
                        let _ = self.store.record_event(
                            &id,
                            None,
                            "task.error",
                            &format!("Execution error: {e}"),
                            None,
                        );
                    }
                }
                _ = tokio::time::sleep(poll_interval) => {}
            }
        }

        // Wait briefly for in-flight tasks to finish cleanly
        while join_set.join_next().await.is_some() {}
        Ok(())
    }

    /// Passes the Human Gate on a task in `AwaitingApproval` and triggers integration.
    pub async fn approve(&self, task_id: &str) -> Result<WorkItem> {
        let task = self.store.get_task(task_id)?;
        if task.status != TaskStatus::AwaitingApproval {
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: task.status.to_string(),
                to: TaskStatus::Integrating.to_string(),
            });
        }
        self.store.record_event(
            task_id,
            Some(task.current_attempt),
            "gate.approved",
            "Human gate approved; proceeding to integration",
            None,
        )?;
        let handle = self.sandbox_handle_for(&task)?;
        self.integrate_task(&task, &handle).await
    }

    /// Rejects a task in `AwaitingApproval` and sends feedback back to the worker queue.
    pub fn reject(&self, task_id: &str, feedback: &str) -> Result<WorkItem> {
        let task = self.store.get_task(task_id)?;
        if task.status != TaskStatus::AwaitingApproval {
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: task.status.to_string(),
                to: TaskStatus::Queued.to_string(),
            });
        }

        let formatted = format!("Human review feedback:\n{feedback}");
        self.store.set_task_feedback(task_id, Some(&formatted))?;
        self.store.ensure_remaining_attempt(task_id)?;
        self.store.update_task_status(task_id, TaskStatus::Queued)?;
        self.store.record_event(
            task_id,
            Some(task.current_attempt),
            "gate.rejected",
            &format!("Human gate rejected; re-queued with feedback: {feedback}"),
            None,
        )?;
        self.store.get_task(task_id)
    }

    /// Re-queues a failed task for another attempt.
    pub fn retry(&self, task_id: &str) -> Result<WorkItem> {
        let task = self.store.get_task(task_id)?;
        if task.status != TaskStatus::Failed {
            return Err(FactoryError::InvalidTransition {
                task_id: task.id,
                from: task.status.to_string(),
                to: TaskStatus::Queued.to_string(),
            });
        }
        self.store.ensure_remaining_attempt(task_id)?;
        self.store.update_task_status(task_id, TaskStatus::Queued)?;
        self.store.record_event(
            task_id,
            Some(task.current_attempt),
            "task.retried",
            "Task manually re-queued for retry",
            None,
        )?;
        self.store.get_task(task_id)
    }

    /// Cancels a task and cleans up its worktree if present.
    pub async fn cancel(&self, task_id: &str) -> Result<WorkItem> {
        let task = self.store.get_task(task_id)?;
        if let Ok(handle) = self.sandbox_handle_for(&task) {
            let _ = self.sandbox.cleanup(&handle, false).await;
        }
        self.store
            .update_task_status(task_id, TaskStatus::Cancelled)?;
        self.store.record_event(
            task_id,
            Some(task.current_attempt),
            "task.cancelled",
            "Task cancelled",
            None,
        )?;
        self.store.get_task(task_id)
    }

    async fn execute_claimed_task(&self, task_id: &str) -> Result<WorkItem> {
        loop {
            let mut task = self.store.get_task(task_id)?;
            if task.current_attempt >= task.max_attempts {
                self.store.update_task_status(task_id, TaskStatus::Failed)?;
                self.store.record_event(
                    task_id,
                    Some(task.current_attempt),
                    "task.failed",
                    &format!("Exhausted max attempts ({})", task.max_attempts),
                    None,
                )?;
                return self.store.get_task(task_id);
            }

            // 1. Prepare Sandbox
            self.store
                .update_task_status(task_id, TaskStatus::Preparing)?;
            let handle = match self.sandbox.prepare(&task).await {
                Ok(h) => h,
                Err(e) => {
                    self.store.update_task_status(task_id, TaskStatus::Failed)?;
                    self.store.record_event(
                        task_id,
                        Some(task.current_attempt),
                        "sandbox.failed",
                        &format!("Sandbox preparation failed: {e}"),
                        None,
                    )?;
                    return Err(e);
                }
            };

            self.store.update_task_workspace(
                task_id,
                Some(&handle.branch),
                Some(&handle.workdir),
            )?;
            let attempt_num = self.store.increment_attempt(task_id)?;
            task = self.store.get_task(task_id)?;

            self.store.record_event(
                task_id,
                Some(attempt_num),
                "sandbox.ready",
                &format!(
                    "Prepared worktree {} on branch `{}`",
                    handle.workdir.display(),
                    handle.branch
                ),
                None,
            )?;

            // 2. Resolve Worker & Assemble Context
            let (worker_name, worker_profile) = self
                .config
                .resolve_worker_profile(task.worker.as_deref())?;
            let worker = CliWorker::new(worker_name.clone(), worker_profile);
            let prompt = self
                .context
                .build_prompt(&handle.workdir, &task, attempt_num);

            let task_logs_dir = self.config.logs_dir(&self.repo_root).join(&task.id);
            let prompt_file = task_logs_dir.join(format!("attempt-{attempt_num}.prompt.md"));
            let log_file = task_logs_dir.join(format!("attempt-{attempt_num}.log"));

            // 3. Execute Worker
            self.store
                .update_task_status(task_id, TaskStatus::Running)?;
            let attempt_id =
                self.store
                    .start_attempt(task_id, attempt_num, worker.name(), Some(&log_file))?;
            self.store.record_event(
                task_id,
                Some(attempt_num),
                "worker.started",
                &format!("Started worker `{}` (attempt {attempt_num}/{})", worker.name(), task.max_attempts),
                None,
            )?;

            let req = WorkerRequest {
                task: task.clone(),
                attempt_num,
                workdir: handle.workdir.clone(),
                prompt,
                prompt_file,
                log_file: log_file.clone(),
                timeout: Duration::from_secs(task.timeout_secs),
            };

            let worker_outcome = match worker.execute(&req).await {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("Worker execution error: {e}");
                    self.store.finish_attempt(
                        attempt_id,
                        AttemptStatus::Failed,
                        None,
                        None,
                        Some(&msg),
                    )?;
                    self.store.set_task_feedback(task_id, Some(&msg))?;
                    self.store.record_event(
                        task_id,
                        Some(attempt_num),
                        "worker.failed",
                        &msg,
                        None,
                    )?;
                    if attempt_num < task.max_attempts {
                        continue;
                    }
                    self.store.update_task_status(task_id, TaskStatus::Failed)?;
                    return self.store.get_task(task_id);
                }
            };

            if !worker_outcome.success {
                let feedback = format!(
                    "Worker `{}` exited with status {:?}.\nStderr:\n{}\nStdout:\n{}",
                    worker.name(),
                    worker_outcome.exit_code,
                    worker_outcome.stderr.trim(),
                    worker_outcome.stdout.trim()
                );
                self.store.finish_attempt(
                    attempt_id,
                    AttemptStatus::Failed,
                    worker_outcome.exit_code,
                    None,
                    Some("worker exited non-zero"),
                )?;
                self.store.set_task_feedback(task_id, Some(&feedback))?;
                self.store.record_event(
                    task_id,
                    Some(attempt_num),
                    "worker.failed",
                    &format!(
                        "Worker `{}` exited with {:?} ({}ms)",
                        worker.name(),
                        worker_outcome.exit_code,
                        worker_outcome.duration_ms
                    ),
                    None,
                )?;
                if attempt_num < task.max_attempts {
                    continue;
                }
                self.store.update_task_status(task_id, TaskStatus::Failed)?;
                return self.store.get_task(task_id);
            }

            self.store.record_event(
                task_id,
                Some(attempt_num),
                "worker.completed",
                &format!(
                    "Worker `{}` completed in {}ms",
                    worker.name(),
                    worker_outcome.duration_ms
                ),
                None,
            )?;

            // Commit any uncommitted edits so verification & diffs snapshot a clean commit
            let _ = git::commit_all_if_dirty(
                &handle.workdir,
                &format!("factory({}): attempt {} - {}", task.id, attempt_num, task.title),
            )
            .await;

            // 4. Independent Verification Oracle
            self.store
                .update_task_status(task_id, TaskStatus::Verifying)?;
            let report = self.verifier.verify(&handle.workdir, &task).await?;
            let passed_count = report.results.iter().filter(|r| r.passed).count();
            let total_count = report.results.len();

            if !report.passed {
                let feedback = report.format_feedback(self.config.context.max_feedback_chars);
                let summary = format!("verification failed ({passed_count}/{total_count} passed)");
                self.store.finish_attempt(
                    attempt_id,
                    AttemptStatus::Failed,
                    worker_outcome.exit_code,
                    Some(&report),
                    Some(&summary),
                )?;
                self.store.set_task_feedback(task_id, Some(&feedback))?;
                self.store.record_event(
                    task_id,
                    Some(attempt_num),
                    "verification.failed",
                    &summary,
                    None,
                )?;

                if attempt_num < task.max_attempts {
                    continue;
                }
                self.store.update_task_status(task_id, TaskStatus::Failed)?;
                return self.store.get_task(task_id);
            }

            let summary = format!("verification passed ({passed_count}/{total_count} checks)");
            self.store.finish_attempt(
                attempt_id,
                AttemptStatus::Passed,
                worker_outcome.exit_code,
                Some(&report),
                Some(&summary),
            )?;
            self.store.set_task_feedback(task_id, None)?;
            self.store.record_event(
                task_id,
                Some(attempt_num),
                "verification.passed",
                &summary,
                None,
            )?;

            // 5. Governance / Human Gate
            let require_approval = task
                .require_approval
                .unwrap_or(self.config.policy.require_approval);
            if require_approval {
                self.store
                    .update_task_status(task_id, TaskStatus::AwaitingApproval)?;
                self.store.record_event(
                    task_id,
                    Some(attempt_num),
                    "gate.awaiting_approval",
                    "All verification checks passed; waiting for human approval",
                    None,
                )?;
                return self.store.get_task(task_id);
            }

            // 6. Integrator
            return self.integrate_task(&task, &handle).await;
        }
    }

    async fn integrate_task(
        &self,
        task: &WorkItem,
        handle: &SandboxHandle,
    ) -> Result<WorkItem> {
        self.store
            .update_task_status(&task.id, TaskStatus::Integrating)?;
        match self
            .integrator
            .integrate(task, handle, self.verifier.as_ref())
            .await
        {
            Ok(outcome) => {
                if self.config.integration.cleanup_worktree {
                    let delete_branch =
                        outcome.merged && self.config.integration.mode == IntegrationMode::LocalMerge;
                    let _ = self.sandbox.cleanup(handle, delete_branch).await;
                }
                self.store
                    .update_task_status(&task.id, TaskStatus::Done)?;
                self.store.record_event(
                    &task.id,
                    Some(task.current_attempt),
                    "task.done",
                    &outcome.summary,
                    None,
                )?;
                self.store.get_task(&task.id)
            }
            Err(e) => {
                let msg = format!("Integration failed: {e}");
                self.store.set_task_feedback(&task.id, Some(&msg))?;
                self.store
                    .update_task_status(&task.id, TaskStatus::Failed)?;
                self.store.record_event(
                    &task.id,
                    Some(task.current_attempt),
                    "integration.failed",
                    &msg,
                    None,
                )?;
                Err(e)
            }
        }
    }

    fn sandbox_handle_for(&self, task: &WorkItem) -> Result<SandboxHandle> {
        let branch = task.branch_name.clone().ok_or_else(|| {
            FactoryError::Sandbox(format!("task `{}` has no branch yet", task.id))
        })?;
        let workdir = task.worktree_path.clone().ok_or_else(|| {
            FactoryError::Sandbox(format!("task `{}` has no worktree yet", task.id))
        })?;
        Ok(SandboxHandle {
            task_id: task.id.clone(),
            workdir,
            branch,
        })
    }
}
