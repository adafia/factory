use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;

use crate::clean::{CleanOptions, CleanReport};
use crate::config::{
    CheckSpec, ContextSettings, CoreSettings, FactoryConfig, IntegrationMode, IntegrationSettings,
    PolicySettings, RetentionSettings, VerificationSettings, WorkerSettings,
};
use crate::context::ContextAssembler;
use crate::detect::{default_worker_profiles, detect_installed_workers, detect_project_stacks};
use crate::error::{FactoryError, Result};
use crate::git;
use crate::integrator::{GitIntegrator, Integrator};
use crate::model::{AttemptRecord, AttemptStatus, FactoryEvent, TaskStatus, WorkItem};
use crate::paths::{RepoPaths, StorageMode, repo_paths_for_mode, resolve_repo_paths};
use crate::sandbox::{GitWorktreeSandbox, Sandbox, SandboxHandle};
use crate::spec::{WorkSpec, validate_task_id};
use crate::store::SqliteStore;
use crate::verifier::{ShellVerifier, Verifier};
use crate::worker::{CliWorker, Worker, WorkerRequest};

/// Options for smart `factory init`.
#[derive(Debug, Clone)]
pub struct InitOptions {
    pub mode: StorageMode,
    pub force: bool,
    pub refresh: bool,
    pub worker: Option<String>,
}

impl Default for InitOptions {
    fn default() -> Self {
        Self {
            mode: StorageMode::Private,
            force: false,
            refresh: false,
            worker: None,
        }
    }
}

/// Summary returned by `FactoryEngine::init_repo_smart`.
#[derive(Debug, Clone)]
pub struct InitSummary {
    pub paths: RepoPaths,
    pub base_branch: String,
    pub has_commits: bool,
    pub selected_worker: String,
    pub detected_workers: Vec<String>,
    pub detected_stacks: Vec<String>,
    pub added_checks: Vec<CheckSpec>,
    pub refreshed: bool,
}

/// Callback invoked synchronously whenever `FactoryEngine` records a lifecycle event.
pub type EventListener = Arc<dyn Fn(&FactoryEvent) + Send + Sync>;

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
    event_listener: Option<EventListener>,
}

impl FactoryEngine {
    pub fn open(repo_root: PathBuf) -> Result<Self> {
        let paths = resolve_repo_paths(&repo_root)?;
        let config = FactoryConfig::load_for_paths(&paths)?;
        if paths.mode == StorageMode::Private || config.factory.state_dir.is_none() {
            let _ = paths.touch_metadata();
        }
        Self::from_config_and_paths(repo_root, config, Some(paths))
    }

    pub fn from_config(repo_root: PathBuf, config: FactoryConfig) -> Result<Self> {
        Self::from_config_and_paths(repo_root, config, None)
    }

    fn from_config_and_paths(
        repo_root: PathBuf,
        config: FactoryConfig,
        paths: Option<RepoPaths>,
    ) -> Result<Self> {
        let store = SqliteStore::open(&config.db_path(&repo_root))?;
        let mut assembler = ContextAssembler::new(config.context.clone());
        if let Some(ref repo_paths) = paths {
            assembler = assembler.with_private_steering(repo_paths.private_steering_path());
        }
        let context = Arc::new(assembler);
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
            event_listener: None,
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

    /// Registers a listener invoked whenever this engine records a lifecycle event.
    pub fn with_event_listener(mut self, listener: EventListener) -> Self {
        self.event_listener = Some(listener);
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

    /// Safely cleans up orphaned or terminal (`done`/`cancelled`) worktrees and optionally logs.
    pub async fn clean(&self, opts: CleanOptions) -> Result<CleanReport> {
        crate::clean::clean_workspace(&self.repo_root, &self.config, &self.store, opts).await
    }

    fn record_event(
        &self,
        task_id: &str,
        attempt_num: Option<u32>,
        event_type: &str,
        message: &str,
        metadata: Option<serde_json::Value>,
    ) -> Result<FactoryEvent> {
        let event = self
            .store
            .record_event(task_id, attempt_num, event_type, message, metadata)?;
        if let Some(listener) = &self.event_listener {
            listener(&event);
        }
        Ok(event)
    }

    /// Initializes `factory` for a git repository in Private (zero-footprint) mode by default.
    pub async fn init_repo(repo_root: &Path, force: bool) -> Result<PathBuf> {
        let summary = Self::init_repo_smart(
            repo_root,
            InitOptions {
                mode: StorageMode::Private,
                force,
                refresh: false,
                worker: None,
            },
        )
        .await?;
        Ok(summary.paths.config_path)
    }

    /// Initializes `factory` in either `StorageMode::Private` or `StorageMode::Shared`
    /// with automatic worker and stack/verification-check detection.
    pub async fn init_repo_with_mode(
        repo_root: &Path,
        mode: StorageMode,
        force: bool,
    ) -> Result<RepoPaths> {
        let summary = Self::init_repo_smart(
            repo_root,
            InitOptions {
                mode,
                force,
                refresh: false,
                worker: None,
            },
        )
        .await?;
        Ok(summary.paths)
    }

    /// Smart zero-config initialization: detects installed coding CLIs, project stack and
    /// verification checks, git branch/commit readiness, and supports `--refresh` to merge
    /// newly discovered checks (e.g. after greenfield bootstrap).
    pub async fn init_repo_smart(repo_root: &Path, opts: InitOptions) -> Result<InitSummary> {
        let paths = if opts.refresh {
            resolve_repo_paths(repo_root)?
        } else {
            repo_paths_for_mode(repo_root, opts.mode)?
        };

        let has_commits = git::run_git(repo_root, &["rev-parse", "--verify", "HEAD"])
            .await
            .is_ok();
        let detected_branch = git::current_branch(repo_root)
            .await
            .ok()
            .filter(|b| !b.is_empty() && b != "HEAD")
            .unwrap_or_else(|| "main".to_string());

        let detected_workers_list = detect_installed_workers();
        let detected_workers: Vec<String> = detected_workers_list
            .iter()
            .map(|w| w.name.clone())
            .collect();

        let stacks = detect_project_stacks(repo_root);
        let detected_stacks: Vec<String> = stacks.iter().map(|s| s.name.clone()).collect();
        let detected_checks: Vec<CheckSpec> = stacks.into_iter().flat_map(|s| s.checks).collect();

        if opts.refresh {
            if !paths.config_path.exists() {
                return Err(FactoryError::Config(format!(
                    "cannot refresh: {} does not exist (run `factory init` first)",
                    paths.config_path.display()
                )));
            }
            let mut cfg = FactoryConfig::load_for_paths(&paths)?;
            let existing_names: HashSet<String> = cfg
                .verification
                .checks
                .iter()
                .map(|c| c.name.clone())
                .collect();

            let mut added_checks = Vec::new();
            for check in detected_checks {
                if !existing_names.contains(&check.name) {
                    cfg.verification.checks.push(check.clone());
                    added_checks.push(check);
                }
            }

            if let Some(worker_override) = opts.worker {
                cfg.worker.default = worker_override;
            }

            cfg.save_to_path(&paths.config_path)?;
            paths.touch_metadata()?;

            return Ok(InitSummary {
                paths,
                base_branch: cfg.factory.base_branch,
                has_commits,
                selected_worker: cfg.worker.default,
                detected_workers,
                detected_stacks,
                added_checks,
                refreshed: true,
            });
        }

        if paths.config_path.exists() && !opts.force {
            return Err(FactoryError::Config(format!(
                "{} already exists (pass --force to overwrite or --refresh to update checks)",
                paths.config_path.display()
            )));
        }

        let selected_worker = opts
            .worker
            .or_else(|| detected_workers.first().cloned())
            .unwrap_or_else(|| "agy".to_string());

        let integration_mode = match paths.mode {
            StorageMode::Private => IntegrationMode::BranchOnly,
            StorageMode::Shared => IntegrationMode::LocalMerge,
        };

        let cfg = FactoryConfig {
            factory: CoreSettings {
                base_branch: detected_branch.clone(),
                state_dir: None,
                ..CoreSettings::default()
            },
            context: ContextSettings::default(),
            worker: WorkerSettings {
                default: selected_worker.clone(),
                profiles: default_worker_profiles(),
            },
            verification: VerificationSettings {
                holdout_dir: None,
                checks: detected_checks.clone(),
                holdout_checks: vec![],
            },
            integration: IntegrationSettings {
                mode: integration_mode,
                branch_prefix: "feat/".to_string(),
                rebase: true,
                reverify_after_rebase: true,
                cleanup_worktree: true,
            },
            policy: PolicySettings::default(),
            retention: RetentionSettings::default(),
        };

        cfg.save_to_path(&paths.config_path)?;
        paths.touch_metadata()?;

        std::fs::create_dir_all(cfg.worktrees_dir(repo_root))?;
        std::fs::create_dir_all(cfg.logs_dir(repo_root))?;
        std::fs::create_dir_all(cfg.holdout_dir(repo_root))?;
        if paths.mode == StorageMode::Private {
            std::fs::create_dir_all(paths.default_specs_dir())?;
        }
        let _ = SqliteStore::open(&cfg.db_path(repo_root))?;

        Ok(InitSummary {
            paths,
            base_branch: detected_branch,
            has_commits,
            selected_worker,
            detected_workers,
            detected_stacks,
            added_checks: detected_checks,
            refreshed: false,
        })
    }

    pub fn enqueue(&self, spec: WorkSpec) -> Result<WorkItem> {
        let mut item = spec.try_into_work_item(&self.config)?;
        validate_task_id(&item.id)?;

        if !item.depends_on.is_empty() {
            let mut seen = HashSet::new();
            let mut deduped = Vec::with_capacity(item.depends_on.len());
            for dep in &item.depends_on {
                validate_task_id(dep)?;
                if dep == &item.id {
                    return Err(FactoryError::InvalidDependency(format!(
                        "task `{}` cannot depend on itself",
                        item.id
                    )));
                }
                if seen.insert(dep.as_str()) {
                    deduped.push(dep.clone());
                }
            }
            item.depends_on = deduped;

            let existing = self.store.list_tasks()?;
            let existing_ids: HashSet<&str> = existing.iter().map(|t| t.id.as_str()).collect();

            for dep in &item.depends_on {
                if !existing_ids.contains(dep.as_str()) {
                    return Err(FactoryError::InvalidDependency(format!(
                        "task `{}` depends on unknown task `{dep}`",
                        item.id
                    )));
                }
            }

            let mut candidate_graph = existing;
            candidate_graph.push(item.clone());
            validate_dependency_graph(&candidate_graph)?;
        }

        self.store.insert_task(&item)?;
        self.record_event(
            &item.id,
            None,
            "task.queued",
            &format!("Enqueued task `{}`: {}", item.id, item.title),
            None,
        )?;
        Ok(item)
    }

    /// Validates the persisted task dependency graph for cycles.
    pub fn validate_dependency_graph(&self) -> Result<()> {
        let tasks = self.store.list_tasks()?;
        validate_dependency_graph(&tasks)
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
        let _ =
            crate::clean::prune_expired_artifacts(&self.repo_root, &self.config, &self.store).await;

        let task = self.store.claim_task(task_id)?;
        self.execute_claimed_task(&task.id).await
    }

    /// Drains all runnable tasks in dependency order with bounded concurrency.
    pub async fn drain_queue(&self, concurrency: usize) -> Result<Vec<WorkItem>> {
        let concurrency = concurrency.max(1);
        let _ =
            crate::clean::prune_expired_artifacts(&self.repo_root, &self.config, &self.store).await;
        let recovered = self.store.recover_interrupted_tasks()?;
        if recovered > 0 {
            self.record_event(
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
                        let _ = self.record_event(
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

        self.record_blocked_queued_tasks()?;
        Ok(completed)
    }

    /// Runs a continuous daemon loop dispatching runnable tasks until `shutdown` resolves.
    pub async fn watch<F>(
        &self,
        concurrency: usize,
        poll_interval: Duration,
        shutdown: F,
    ) -> Result<()>
    where
        F: Future<Output = ()>,
    {
        let _watch_lock = WatchLock::acquire(self.config.watch_lock_path(&self.repo_root))?;
        let concurrency = concurrency.max(1);
        let recovered = self.store.recover_interrupted_tasks()?;
        if recovered > 0 {
            let _ = self.record_event(
                "_engine",
                None,
                "engine.recover",
                &format!("Recovered {recovered} interrupted task(s) back to queued"),
                None,
            );
        }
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
                        let _ = self.record_event(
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
        self.record_event(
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
        self.record_event(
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
        self.record_event(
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
        self.record_event(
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
                self.record_event(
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
                    self.record_event(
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

            self.record_event(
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
            let (worker_name, worker_profile) =
                self.config.resolve_worker_profile(task.worker.as_deref())?;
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
            self.record_event(
                task_id,
                Some(attempt_num),
                "worker.started",
                &format!(
                    "Started worker `{}` (attempt {attempt_num}/{})",
                    worker.name(),
                    task.max_attempts
                ),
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
                    self.record_event(task_id, Some(attempt_num), "worker.failed", &msg, None)?;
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
                self.record_event(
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

            self.record_event(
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

            // Commit any uncommitted edits using a clean Conventional Commit subject line
            let _ = git::commit_all_if_dirty(
                &handle.workdir,
                &git::format_conventional_commit(&task.title),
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
                self.record_event(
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
            self.record_event(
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
                self.record_event(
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

    async fn integrate_task(&self, task: &WorkItem, handle: &SandboxHandle) -> Result<WorkItem> {
        self.store
            .update_task_status(&task.id, TaskStatus::Integrating)?;
        match self
            .integrator
            .integrate(task, handle, self.verifier.as_ref())
            .await
        {
            Ok(outcome) => {
                if self.config.integration.cleanup_worktree {
                    let delete_branch = outcome.merged
                        && self.config.integration.mode == IntegrationMode::LocalMerge;
                    let _ = self.sandbox.cleanup(handle, delete_branch).await;
                }
                self.store.update_task_status(&task.id, TaskStatus::Done)?;
                self.record_event(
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
                self.record_event(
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

    fn record_blocked_queued_tasks(&self) -> Result<()> {
        let all_tasks = self.store.list_tasks()?;
        let task_by_id: HashMap<&str, &WorkItem> =
            all_tasks.iter().map(|t| (t.id.as_str(), t)).collect();

        for task in &all_tasks {
            if task.status != TaskStatus::Queued || task.depends_on.is_empty() {
                continue;
            }

            let mut visited: HashSet<&str> = HashSet::new();
            let mut queue: VecDeque<&str> = VecDeque::new();
            let mut blocking: Vec<(&str, TaskStatus)> = Vec::new();

            for dep in &task.depends_on {
                if visited.insert(dep.as_str()) {
                    queue.push_back(dep.as_str());
                }
            }

            while let Some(dep_id) = queue.pop_front() {
                if let Some(dep_task) = task_by_id.get(dep_id) {
                    match dep_task.status {
                        TaskStatus::Failed | TaskStatus::Cancelled => {
                            blocking.push((dep_task.id.as_str(), dep_task.status));
                        }
                        TaskStatus::Queued => {
                            for upstream in &dep_task.depends_on {
                                if visited.insert(upstream.as_str()) {
                                    queue.push_back(upstream.as_str());
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }

            if !blocking.is_empty() {
                let details = blocking
                    .iter()
                    .map(|(dep_id, status)| format!("{dep_id} ({status})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let metadata = serde_json::json!({
                    "blocking_dependencies": blocking
                        .iter()
                        .map(|(dep_id, status)| {
                            serde_json::json!({
                                "task_id": dep_id,
                                "status": status.as_str(),
                            })
                        })
                        .collect::<Vec<_>>()
                });
                self.record_event(
                    &task.id,
                    None,
                    "engine.blocked",
                    &format!("Task `{}` is blocked on dependencies: {details}", task.id),
                    Some(metadata),
                )?;
            }
        }

        Ok(())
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

/// Validates that the given task dependency graph contains no cycles.
pub fn validate_dependency_graph(tasks: &[WorkItem]) -> Result<()> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum VisitState {
        Unvisited,
        Visiting,
        Visited,
    }

    let mut edges: BTreeMap<&str, &[String]> = BTreeMap::new();
    for task in tasks {
        edges.insert(task.id.as_str(), task.depends_on.as_slice());
    }

    let mut state: HashMap<&str, VisitState> = edges
        .keys()
        .map(|&id| (id, VisitState::Unvisited))
        .collect();
    let mut stack: Vec<&str> = Vec::new();

    fn dfs<'a>(
        node: &'a str,
        edges: &BTreeMap<&'a str, &'a [String]>,
        state: &mut HashMap<&'a str, VisitState>,
        stack: &mut Vec<&'a str>,
    ) -> Result<()> {
        state.insert(node, VisitState::Visiting);
        stack.push(node);

        if let Some(deps) = edges.get(node) {
            for dep in *deps {
                let dep_str = dep.as_str();
                if dep_str == node {
                    return Err(FactoryError::DependencyCycle(format!("{node} -> {node}")));
                }
                match state.get(dep_str).copied() {
                    Some(VisitState::Visiting) => {
                        let start = stack.iter().position(|&id| id == dep_str).unwrap_or(0);
                        let mut cycle: Vec<&str> = stack[start..].to_vec();
                        cycle.push(dep_str);
                        return Err(FactoryError::DependencyCycle(cycle.join(" -> ")));
                    }
                    Some(VisitState::Unvisited) => {
                        dfs(dep_str, edges, state, stack)?;
                    }
                    Some(VisitState::Visited) | None => {}
                }
            }
        }

        stack.pop();
        state.insert(node, VisitState::Visited);
        Ok(())
    }

    for &node in edges.keys() {
        if state.get(node).copied() == Some(VisitState::Unvisited) {
            dfs(node, &edges, &mut state, &mut stack)?;
        }
    }

    Ok(())
}

/// RAII guard for the exclusive `.factory/watch.lock` file.
#[derive(Debug)]
pub struct WatchLock {
    path: PathBuf,
    pid: u32,
}

impl WatchLock {
    pub fn acquire(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let current_pid = std::process::id();
        const MAX_ATTEMPTS: usize = 5;

        for _ in 0..MAX_ATTEMPTS {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    if let Err(err) = writeln!(file, "{current_pid}").and_then(|()| file.sync_all())
                    {
                        drop(file);
                        let _ = std::fs::remove_file(&path);
                        return Err(err.into());
                    }
                    return Ok(Self {
                        path,
                        pid: current_pid,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    let existing_pid = read_lock_pid(&path).or_else(|| {
                        std::thread::sleep(Duration::from_millis(20));
                        read_lock_pid(&path)
                    });

                    if let Some(pid) = existing_pid
                        && is_pid_alive(pid)
                    {
                        return Err(FactoryError::WatchLock(format!(
                            "another `factory watch` instance is already running (PID {pid}, lockfile: {})",
                            path.display()
                        )));
                    }

                    match std::fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                Err(err) => return Err(err.into()),
            }
        }

        Err(FactoryError::WatchLock(format!(
            "failed to acquire watch lock at {} after {MAX_ATTEMPTS} attempts",
            path.display()
        )))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }
}

impl Drop for WatchLock {
    fn drop(&mut self) {
        if read_lock_pid(&self.path) == Some(self.pid) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn read_lock_pid(path: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(path).ok()?;
    let pid = raw.trim().parse::<u32>().ok()?;
    if pid == 0 { None } else { Some(pid) }
}

#[cfg(unix)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    match std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
    {
        Ok(output) => {
            if output.status.success() {
                return true;
            }
            let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            stderr.contains("operation not permitted")
                || stderr.contains("not owner")
                || stderr.contains("eperm")
        }
        Err(_) => false,
    }
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let filter = format!("PID eq {pid}");
    match std::process::Command::new("tasklist")
        .args(["/FI", &filter, "/NH", "/FO", "CSV"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
    {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let needle = format!(",\"{pid}\",");
            stdout.lines().any(|line| line.contains(&needle))
        }
        _ => false,
    }
}

#[cfg(all(not(unix), not(windows)))]
fn is_pid_alive(pid: u32) -> bool {
    pid > 0
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn make_task(id: &str, depends_on: Vec<&str>) -> WorkItem {
        let now = Utc::now();
        WorkItem {
            id: id.to_string(),
            title: format!("Task {id}"),
            description: String::new(),
            acceptance_criteria: vec![],
            base_branch: "main".to_string(),
            worker: None,
            depends_on: depends_on.into_iter().map(String::from).collect(),
            max_attempts: 1,
            timeout_secs: 30,
            require_approval: Some(false),
            holdout_checks: vec![],
            status: TaskStatus::Queued,
            branch_name: None,
            worktree_path: None,
            current_attempt: 0,
            last_feedback: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn spawn_and_reap_dead_pid() -> u32 {
        #[cfg(windows)]
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit /b 0"])
            .spawn()
            .expect("short-lived child should spawn");
        #[cfg(not(windows))]
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("short-lived child should spawn");
        let pid = child.id();
        let _ = child.wait();
        pid
    }

    #[test]
    fn validate_dependency_graph_accepts_acyclic_graphs() {
        assert!(validate_dependency_graph(&[]).is_ok());

        let diamond = vec![
            make_task("a", vec![]),
            make_task("b", vec!["a"]),
            make_task("c", vec!["a"]),
            make_task("d", vec!["b", "c"]),
        ];
        assert!(validate_dependency_graph(&diamond).is_ok());
    }

    #[test]
    fn validate_dependency_graph_detects_cycles() {
        let self_cycle = vec![make_task("a", vec!["a"])];
        let err = validate_dependency_graph(&self_cycle).unwrap_err();
        assert!(matches!(err, FactoryError::DependencyCycle(ref msg) if msg.contains("a -> a")));

        let two_cycle = vec![make_task("a", vec!["b"]), make_task("b", vec!["a"])];
        let err = validate_dependency_graph(&two_cycle).unwrap_err();
        assert!(matches!(err, FactoryError::DependencyCycle(_)));

        let three_cycle_with_prefix = vec![
            make_task("entry", vec!["a"]),
            make_task("a", vec!["b"]),
            make_task("b", vec!["c"]),
            make_task("c", vec!["a"]),
        ];
        let err = validate_dependency_graph(&three_cycle_with_prefix).unwrap_err();
        match err {
            FactoryError::DependencyCycle(cycle) => {
                assert!(cycle.contains("a -> b -> c -> a"), "got cycle: {cycle}");
                assert!(
                    !cycle.contains("entry"),
                    "cycle path should not include non-cycle prefix: {cycle}"
                );
            }
            other => panic!("expected DependencyCycle, got {other:?}"),
        }
    }

    #[test]
    fn watch_lock_enforces_exclusivity_and_cleans_up_on_drop() {
        let dir = tempfile::TempDir::new().unwrap();
        let lock_path = dir.path().join(".factory").join("watch.lock");

        {
            let lock = WatchLock::acquire(&lock_path).unwrap();
            assert_eq!(lock.pid(), std::process::id());
            assert!(lock_path.exists());
            assert_eq!(read_lock_pid(&lock_path), Some(std::process::id()));

            // Second acquire while held must fail cleanly
            let err = WatchLock::acquire(&lock_path).unwrap_err();
            assert!(
                matches!(err, FactoryError::WatchLock(ref msg) if msg.contains("already running")),
                "expected WatchLock error, got {err:?}"
            );
            // Lockfile must remain untouched
            assert!(lock_path.exists());
        }

        // Dropped -> lockfile automatically removed
        assert!(!lock_path.exists());

        // Re-acquiring succeeds after drop
        let lock2 = WatchLock::acquire(&lock_path).unwrap();
        assert!(lock_path.exists());
        drop(lock2);
        assert!(!lock_path.exists());
    }

    #[test]
    fn watch_lock_recovers_from_stale_dead_pid() {
        let dir = tempfile::TempDir::new().unwrap();
        let lock_path = dir.path().join(".factory").join("watch.lock");
        std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

        let dead_pid = spawn_and_reap_dead_pid();
        assert!(!is_pid_alive(dead_pid));
        std::fs::write(&lock_path, format!("{dead_pid}\n")).unwrap();

        let lock = WatchLock::acquire(&lock_path).unwrap();
        assert_eq!(lock.pid(), std::process::id());
        assert_eq!(read_lock_pid(&lock_path), Some(std::process::id()));

        drop(lock);
        assert!(!lock_path.exists());
    }
}
