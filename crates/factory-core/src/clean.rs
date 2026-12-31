use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};

use crate::config::FactoryConfig;
use crate::error::Result;
use crate::git;
use crate::model::TaskStatus;
use crate::paths::{
    REPO_METADATA_FILENAME, RepoMetadata, global_cache_dir, global_data_dir, resolve_repo_paths,
};
use crate::store::SqliteStore;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanOptions {
    pub dry_run: bool,
    pub all_logs: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanReport {
    pub dry_run: bool,
    pub removed_worktrees: Vec<PathBuf>,
    pub removed_logs: Vec<PathBuf>,
    pub skipped_active: Vec<String>,
}

/// Returns true only for terminal-cleaned statuses (`done`, `cancelled`) or orphaned
/// entries with no task row in SQLite. Active and `failed` tasks are preserved so
/// operators can still inspect diffs, approve, or retry them.
pub(crate) fn is_cleanable_status(status: Option<TaskStatus>) -> bool {
    matches!(
        status,
        None | Some(TaskStatus::Done | TaskStatus::Cancelled)
    )
}

pub async fn clean_workspace(
    repo_root: &Path,
    config: &FactoryConfig,
    store: &SqliteStore,
    opts: CleanOptions,
) -> Result<CleanReport> {
    let tasks = store.list_tasks()?;
    let tasks_by_id: HashMap<&str, TaskStatus> =
        tasks.iter().map(|t| (t.id.as_str(), t.status)).collect();

    let mut tasks_by_worktree: HashMap<PathBuf, (&str, TaskStatus)> = HashMap::new();
    for task in &tasks {
        if let Some(wt) = &task.worktree_path {
            tasks_by_worktree.insert(wt.clone(), (task.id.as_str(), task.status));
            if let Ok(canon) = wt.canonicalize() {
                tasks_by_worktree.insert(canon, (task.id.as_str(), task.status));
            }
        }
    }

    let mut report = CleanReport {
        dry_run: opts.dry_run,
        removed_worktrees: Vec::new(),
        removed_logs: Vec::new(),
        skipped_active: Vec::new(),
    };
    let mut skipped_set: BTreeSet<String> = BTreeSet::new();

    // 1. Scan `.factory/worktrees/*`
    let worktrees_dir = config.worktrees_dir(repo_root);
    if worktrees_dir.exists() {
        for path in sorted_dir_entries(&worktrees_dir)? {
            let entry_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();

            let matched = tasks_by_id
                .get(entry_name.as_str())
                .copied()
                .map(|status| (entry_name.as_str(), status))
                .or_else(|| tasks_by_worktree.get(&path).copied())
                .or_else(|| {
                    path.canonicalize()
                        .ok()
                        .and_then(|canon| tasks_by_worktree.get(&canon).copied())
                });

            let status = matched.map(|(_, s)| s);
            if is_cleanable_status(status) {
                if !opts.dry_run {
                    remove_worktree_entry(repo_root, &path).await?;
                }
                report.removed_worktrees.push(path);
            } else if let Some((task_id, _)) = matched {
                skipped_set.insert(task_id.to_string());
            }
        }
    }

    if !opts.dry_run {
        let _ = git::run_git(repo_root, &["worktree", "prune"]).await;
    }

    // 2. Optionally scan `.factory/logs/*`
    if opts.all_logs {
        let logs_dir = config.logs_dir(repo_root);
        if logs_dir.exists() {
            for path in sorted_dir_entries(&logs_dir)? {
                let entry_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();

                let status = tasks_by_id.get(entry_name.as_str()).copied();
                if is_cleanable_status(status) {
                    if !opts.dry_run {
                        remove_path_entry(&path)?;
                    }
                    report.removed_logs.push(path);
                } else {
                    skipped_set.insert(entry_name);
                }
            }
        }
    }

    report.skipped_active = skipped_set.into_iter().collect();
    Ok(report)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalCleanOptions {
    pub dry_run: bool,
    pub all_logs: bool,
    pub prune_missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDiskUsage {
    pub repo_key: String,
    pub repo_root: Option<PathBuf>,
    pub missing: bool,
    pub data_bytes: u64,
    pub worktrees_bytes: u64,
    pub logs_bytes: u64,
    pub reclaimed_bytes: u64,
    pub removed_worktrees: Vec<PathBuf>,
    pub removed_logs: Vec<PathBuf>,
    pub pruned_repo: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalCleanReport {
    pub dry_run: bool,
    pub data_root: PathBuf,
    pub cache_root: PathBuf,
    pub repos: Vec<RepoDiskUsage>,
    pub total_data_bytes: u64,
    pub total_cache_bytes: u64,
    pub total_reclaimed_bytes: u64,
}

/// Opportunistically prunes expired terminal logs and old failed worktrees according to
/// `[retention]` settings. Never touches active (`queued`, `running`, `awaiting_approval`, etc.) tasks.
pub async fn prune_expired_artifacts(
    repo_root: &Path,
    config: &FactoryConfig,
    store: &SqliteStore,
) -> Result<CleanReport> {
    let mut report = CleanReport::default();
    let tasks = store.list_tasks()?;
    let tasks_by_id: HashMap<&str, (TaskStatus, chrono::DateTime<Utc>)> = tasks
        .iter()
        .map(|t| (t.id.as_str(), (t.status, t.updated_at)))
        .collect();

    // 1. Prune expired failed worktrees
    if config.retention.max_failed_worktree_age_days > 0 {
        let cutoff =
            Utc::now() - ChronoDuration::days(config.retention.max_failed_worktree_age_days as i64);
        let worktrees_dir = config.worktrees_dir(repo_root);
        let mut removed_any = false;
        if worktrees_dir.exists() {
            for path in sorted_dir_entries(&worktrees_dir)? {
                let entry_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if let Some((TaskStatus::Failed, updated_at)) = tasks_by_id.get(entry_name.as_str())
                    && *updated_at < cutoff
                {
                    remove_worktree_entry(repo_root, &path).await?;
                    report.removed_worktrees.push(path);
                    removed_any = true;
                }
            }
        }
        if removed_any {
            let _ = git::run_git(repo_root, &["worktree", "prune"]).await;
        }
    }

    // 2. Prune expired terminal/orphaned logs
    if config.retention.max_log_age_days > 0 {
        let max_age = Duration::from_secs(config.retention.max_log_age_days * 86_400);
        let logs_dir = config.logs_dir(repo_root);
        if logs_dir.exists() {
            for path in sorted_dir_entries(&logs_dir)? {
                let entry_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let status = tasks_by_id.get(entry_name.as_str()).map(|(s, _)| *s);
                if is_cleanable_status(status) && is_path_older_than(&path, max_age) {
                    remove_path_entry(&path)?;
                    report.removed_logs.push(path);
                }
            }
        }
    }

    Ok(report)
}

/// Inspects and cleans all repositories tracked under the global XDG/OS data and cache roots.
pub async fn clean_global(opts: GlobalCleanOptions) -> Result<GlobalCleanReport> {
    let data_root = global_data_dir()?;
    let cache_root = global_cache_dir()?;
    clean_global_in(&data_root, &cache_root, opts).await
}

pub async fn clean_global_in(
    data_root: &Path,
    cache_root: &Path,
    opts: GlobalCleanOptions,
) -> Result<GlobalCleanReport> {
    let data_repos_dir = data_root.join("repos");
    let cache_repos_dir = cache_root.join("repos");

    let mut keys: BTreeSet<String> = BTreeSet::new();
    for parent in [&data_repos_dir, &cache_repos_dir] {
        if parent.exists() {
            for entry in sorted_dir_entries(parent)? {
                if let Some(name) = entry.file_name().map(|n| n.to_string_lossy().to_string()) {
                    keys.insert(name);
                }
            }
        }
    }

    let mut report = GlobalCleanReport {
        dry_run: opts.dry_run,
        data_root: data_root.to_path_buf(),
        cache_root: cache_root.to_path_buf(),
        repos: Vec::new(),
        total_data_bytes: 0,
        total_cache_bytes: 0,
        total_reclaimed_bytes: 0,
    };

    for key in keys {
        let r_data = data_repos_dir.join(&key);
        let r_cache = cache_repos_dir.join(&key);
        let data_bytes = dir_size_bytes(&r_data);
        let worktrees_bytes = dir_size_bytes(&r_cache.join("worktrees"));
        let logs_bytes = dir_size_bytes(&r_cache.join("logs"));
        let cache_bytes = dir_size_bytes(&r_cache);

        report.total_data_bytes += data_bytes;
        report.total_cache_bytes += cache_bytes;

        let meta_path = r_data.join(REPO_METADATA_FILENAME);
        let repo_root = std::fs::read_to_string(&meta_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RepoMetadata>(&raw).ok())
            .map(|m| m.canonical_root);

        let missing = repo_root.as_ref().is_none_or(|p| !p.exists());
        let mut usage = RepoDiskUsage {
            repo_key: key,
            repo_root: repo_root.clone(),
            missing,
            data_bytes,
            worktrees_bytes,
            logs_bytes,
            reclaimed_bytes: 0,
            removed_worktrees: Vec::new(),
            removed_logs: Vec::new(),
            pruned_repo: false,
        };

        if missing {
            if opts.prune_missing {
                usage.reclaimed_bytes = data_bytes + cache_bytes;
                usage.pruned_repo = true;
                if !opts.dry_run {
                    if r_cache.exists() {
                        remove_path_entry(&r_cache)?;
                    }
                    if r_data.exists() {
                        remove_path_entry(&r_data)?;
                    }
                }
            }
        } else if let Some(root) = repo_root
            && let Ok(paths) = resolve_repo_paths(&root)
            && let Ok(cfg) = FactoryConfig::load_for_paths(&paths)
        {
            let db_path = cfg.db_path(&root);
            if db_path.exists()
                && let Ok(store) = SqliteStore::open(&db_path)
            {
                let before_wt = worktrees_bytes;
                let before_logs = logs_bytes;
                let ws_report = clean_workspace(
                    &root,
                    &cfg,
                    &store,
                    CleanOptions {
                        dry_run: opts.dry_run,
                        all_logs: opts.all_logs,
                    },
                )
                .await?;

                let reclaimed = if opts.dry_run {
                    let wt_bytes: u64 = ws_report
                        .removed_worktrees
                        .iter()
                        .map(|p| dir_size_bytes(p))
                        .sum();
                    let log_bytes: u64 = ws_report
                        .removed_logs
                        .iter()
                        .map(|p| dir_size_bytes(p))
                        .sum();
                    wt_bytes + log_bytes
                } else {
                    let after_wt = dir_size_bytes(&r_cache.join("worktrees"));
                    let after_logs = dir_size_bytes(&r_cache.join("logs"));
                    before_wt.saturating_sub(after_wt) + before_logs.saturating_sub(after_logs)
                };
                usage.reclaimed_bytes = reclaimed;
                usage.removed_worktrees = ws_report.removed_worktrees;
                usage.removed_logs = ws_report.removed_logs;
            }
        }

        report.total_reclaimed_bytes += usage.reclaimed_bytes;
        report.repos.push(usage);
    }

    Ok(report)
}

fn is_path_older_than(path: &Path, max_age: Duration) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= max_age)
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        }
    }
    total
}

fn sorted_dir_entries(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        entries.push(entry?.path());
    }
    entries.sort();
    Ok(entries)
}

async fn remove_worktree_entry(repo_root: &Path, path: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };

    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(path)?;
        return Ok(());
    }

    let path_str = path.to_string_lossy().to_string();
    let _ = git::run_git(repo_root, &["worktree", "remove", "--force", &path_str]).await;
    if path.exists() {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn remove_path_entry(path: &Path) -> Result<()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };

    if meta.file_type().is_symlink() || meta.is_file() {
        std::fs::remove_file(path)?;
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use chrono::Utc;
    use tempfile::TempDir;

    use super::*;
    use crate::model::WorkItem;

    fn git_sync(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git should run");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_repo() -> (TempDir, FactoryConfig, SqliteStore) {
        let dir = TempDir::new().unwrap();
        git_sync(dir.path(), &["init", "-b", "main"]);
        git_sync(dir.path(), &["config", "user.name", "Test"]);
        git_sync(dir.path(), &["config", "user.email", "test@factory.local"]);
        std::fs::write(dir.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "/.factory\n").unwrap();
        git_sync(dir.path(), &["add", "."]);
        git_sync(dir.path(), &["commit", "-m", "init"]);

        let cfg = FactoryConfig::default();
        cfg.save_to_repo(dir.path()).unwrap();
        let store = SqliteStore::open(&cfg.db_path(dir.path())).unwrap();
        (dir, cfg, store)
    }

    fn insert_task_with_status(
        store: &SqliteStore,
        id: &str,
        status: TaskStatus,
        worktree_path: Option<PathBuf>,
    ) {
        let now = Utc::now();
        store
            .insert_task(&WorkItem {
                id: id.to_string(),
                title: format!("Task {id}"),
                description: String::new(),
                acceptance_criteria: vec![],
                base_branch: "main".to_string(),
                worker: None,
                depends_on: vec![],
                max_attempts: 1,
                timeout_secs: 60,
                require_approval: Some(false),
                holdout_checks: vec![],
                status,
                branch_name: Some(format!("factory/{id}")),
                worktree_path,
                current_attempt: 1,
                last_feedback: None,
                created_at: now,
                updated_at: now,
            })
            .unwrap();
    }

    #[test]
    fn cleanable_status_policy_preserves_active_and_failed_tasks() {
        assert!(is_cleanable_status(None));
        assert!(is_cleanable_status(Some(TaskStatus::Done)));
        assert!(is_cleanable_status(Some(TaskStatus::Cancelled)));

        for preserved in [
            TaskStatus::Queued,
            TaskStatus::Preparing,
            TaskStatus::Running,
            TaskStatus::Verifying,
            TaskStatus::AwaitingApproval,
            TaskStatus::Integrating,
            TaskStatus::Failed,
        ] {
            assert!(
                !is_cleanable_status(Some(preserved)),
                "status {preserved} must be preserved by clean"
            );
        }
    }

    #[tokio::test]
    async fn clean_workspace_respects_dry_run_active_tasks_and_all_logs() {
        let (repo, cfg, store) = init_repo();
        let wt_dir = cfg.worktrees_dir(repo.path());
        let logs_dir = cfg.logs_dir(repo.path());
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::create_dir_all(&logs_dir).unwrap();

        // Create real git worktrees for done, cancelled, awaiting, failed, and orphaned
        for (id, status) in [
            ("done-task", Some(TaskStatus::Done)),
            ("cancelled-task", Some(TaskStatus::Cancelled)),
            ("awaiting-task", Some(TaskStatus::AwaitingApproval)),
            ("failed-task", Some(TaskStatus::Failed)),
            ("running-task", Some(TaskStatus::Running)),
            ("orphan-wt", None),
        ] {
            let wt_path = wt_dir.join(id);
            git_sync(
                repo.path(),
                &[
                    "worktree",
                    "add",
                    "-b",
                    &format!("factory/{id}"),
                    wt_path.to_str().unwrap(),
                    "main",
                ],
            );
            let task_log_dir = logs_dir.join(id);
            std::fs::create_dir_all(&task_log_dir).unwrap();
            std::fs::write(task_log_dir.join("attempt-1.log"), "log line").unwrap();

            if let Some(st) = status {
                insert_task_with_status(&store, id, st, Some(wt_path));
            }
        }

        // Also add an orphaned plain directory (not registered in git)
        let stray_dir = wt_dir.join("stray-orphan");
        std::fs::create_dir_all(&stray_dir).unwrap();

        // 1. Dry run (without all_logs)
        let dry = clean_workspace(
            repo.path(),
            &cfg,
            &store,
            CleanOptions {
                dry_run: true,
                all_logs: false,
            },
        )
        .await
        .unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.removed_worktrees.len(), 4);
        assert!(dry.removed_logs.is_empty());
        assert_eq!(
            dry.skipped_active,
            vec!["awaiting-task", "failed-task", "running-task"]
        );
        // Nothing actually deleted during dry run
        assert!(wt_dir.join("done-task").exists());
        assert!(wt_dir.join("cancelled-task").exists());
        assert!(wt_dir.join("orphan-wt").exists());
        assert!(stray_dir.exists());

        // 2. Real clean without all_logs
        let real = clean_workspace(
            repo.path(),
            &cfg,
            &store,
            CleanOptions {
                dry_run: false,
                all_logs: false,
            },
        )
        .await
        .unwrap();
        assert!(!real.dry_run);
        assert_eq!(real.removed_worktrees.len(), 4);
        assert!(real.removed_logs.is_empty());
        assert_eq!(
            real.skipped_active,
            vec!["awaiting-task", "failed-task", "running-task"]
        );
        assert!(!wt_dir.join("done-task").exists());
        assert!(!wt_dir.join("cancelled-task").exists());
        assert!(!wt_dir.join("orphan-wt").exists());
        assert!(!stray_dir.exists());
        // Active/failed worktrees preserved
        assert!(wt_dir.join("awaiting-task").exists());
        assert!(wt_dir.join("failed-task").exists());
        assert!(wt_dir.join("running-task").exists());
        // Logs untouched when all_logs=false
        assert!(logs_dir.join("done-task").exists());
        assert!(logs_dir.join("orphan-wt").exists());

        // 3. Real clean with all_logs=true
        let with_logs = clean_workspace(
            repo.path(),
            &cfg,
            &store,
            CleanOptions {
                dry_run: false,
                all_logs: true,
            },
        )
        .await
        .unwrap();
        assert!(with_logs.removed_worktrees.is_empty());
        assert_eq!(with_logs.removed_logs.len(), 3);
        assert_eq!(
            with_logs.skipped_active,
            vec!["awaiting-task", "failed-task", "running-task"]
        );
        assert!(!logs_dir.join("done-task").exists());
        assert!(!logs_dir.join("cancelled-task").exists());
        assert!(!logs_dir.join("orphan-wt").exists());
        assert!(logs_dir.join("awaiting-task").exists());
        assert!(logs_dir.join("failed-task").exists());
        assert!(logs_dir.join("running-task").exists());
    }
}
