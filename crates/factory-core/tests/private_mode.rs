use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use factory_core::{
    FactoryConfig, FactoryEngine, GlobalCleanOptions, InitOptions, IntegrationMode, StorageMode,
    TaskStatus, WorkSpec, WorkerKind, WorkerProfile, clean_global_in, resolve_repo_paths,
};
use tempfile::TempDir;
use tokio::sync::Mutex;

// Serialize tests in this file because they override FACTORY_DATA_DIR / FACTORY_CACHE_DIR.
static ENV_LOCK: Mutex<()> = Mutex::const_new(());

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git command should spawn");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn init_clean_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "OSS Contributor"]);
    git(dir.path(), &["config", "user.email", "dev@example.org"]);
    std::fs::write(dir.path().join("README.md"), "# Upstream OSS Repo\n").unwrap();
    git(dir.path(), &["add", "README.md"]);
    git(dir.path(), &["commit", "-m", "chore: initial commit"]);
    dir
}

fn set_env_dirs(data: &Path, cache: &Path) {
    // SAFETY: guarded by `ENV_LOCK` so no concurrent test in this binary mutates env vars.
    unsafe {
        std::env::set_var("FACTORY_DATA_DIR", data);
        std::env::set_var("FACTORY_CACHE_DIR", cache);
    }
}

fn clear_env_dirs() {
    // SAFETY: guarded by `ENV_LOCK`.
    unsafe {
        std::env::remove_var("FACTORY_DATA_DIR");
        std::env::remove_var("FACTORY_CACHE_DIR");
    }
}

#[tokio::test]
async fn private_mode_leaves_zero_files_in_repo_and_uses_conventional_commits() {
    let _guard = ENV_LOCK.lock().await;
    let xdg = TempDir::new().unwrap();
    let data_root = xdg.path().join("data");
    let cache_root = xdg.path().join("cache");
    set_env_dirs(&data_root, &cache_root);

    let repo = init_clean_repo();

    // 1. Initialize in Private mode (default)
    let paths = FactoryEngine::init_repo_with_mode(repo.path(), StorageMode::Private, false)
        .await
        .unwrap();
    assert_eq!(paths.mode, StorageMode::Private);
    assert!(paths.config_path.starts_with(&data_root));
    assert!(paths.cache_dir.starts_with(&cache_root));
    assert!(paths.metadata_path().exists());

    // ZERO files created or modified in the target repository!
    assert!(!repo.path().join("factory.toml").exists());
    assert!(!repo.path().join(".factory").exists());
    assert!(
        git(repo.path(), &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "private mode must leave git working tree completely untouched"
    );

    // 2. Add private steering note and scripted worker into the external private config
    std::fs::write(
        paths.private_steering_path(),
        "Prefer minimal, idiomatic diffs.",
    )
    .unwrap();

    let mut cfg = FactoryConfig::load_for_paths(&paths).unwrap();
    assert!(cfg.factory.state_dir.is_none());
    assert_eq!(cfg.integration.mode, IntegrationMode::BranchOnly);
    assert_eq!(cfg.integration.branch_prefix, "feat/");
    cfg.policy.require_approval = false;
    cfg.worker.default = "scripted".to_string();

    let worker_profile = if cfg!(windows) {
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("powershell".to_string()),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                r#"$p = [IO.File]::ReadAllText($env:FACTORY_PROMPT_FILE); if (-not $p.Contains('Prefer minimal, idiomatic diffs.')) { exit 2 }; [IO.File]::WriteAllText((Join-Path (Get-Location) 'feature.txt'), "hello`n")"#.to_string(),
            ],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    } else {
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec![
                "-c".to_string(),
                r#"grep -q "Prefer minimal, idiomatic diffs." "$FACTORY_PROMPT_FILE" && echo "hello" > feature.txt"#.to_string(),
            ],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    };
    cfg.worker
        .profiles
        .insert("scripted".to_string(), worker_profile);
    cfg.save_to_path(&paths.config_path).unwrap();

    // 3. Run a task in Private mode
    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let item = engine
        .enqueue(WorkSpec {
            id: Some("add-feature".to_string()),
            title: "Add feature file".to_string(),
            description: "Create feature.txt".to_string(),
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: Some(2),
            timeout_secs: Some(30),
            require_approval: None,
            holdout_checks: vec![],
        })
        .unwrap();

    let done = engine.run_task(&item.id).await.unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    assert_eq!(done.branch_name.as_deref(), Some("feat/add-feature"));

    // Worktree lived in cache_root and was cleaned up on completion
    let wt_path = done.worktree_path.unwrap();
    assert!(wt_path.starts_with(&cache_root));
    assert!(!wt_path.exists());

    // Target repo still has 0 untracked files!
    assert!(
        git(repo.path(), &["status", "--porcelain"])
            .trim()
            .is_empty()
    );

    // Commit message follows natural Conventional Commits (no `factory(...)` prefix)
    let commit_msg = git(
        repo.path(),
        &["log", "-1", "--pretty=%s", "feat/add-feature"],
    );
    assert_eq!(commit_msg.trim(), "feat: add feature file");

    clear_env_dirs();
}

#[tokio::test]
async fn shared_mode_supports_local_toml_overlay_and_global_clean_prunes_missing_repos() {
    let _guard = ENV_LOCK.lock().await;
    let xdg = TempDir::new().unwrap();
    let data_root = xdg.path().join("data");
    let cache_root = xdg.path().join("cache");
    set_env_dirs(&data_root, &cache_root);

    // 1. Shared mode + factory.local.toml overlay
    let shared_repo = init_clean_repo();
    let shared_paths =
        FactoryEngine::init_repo_with_mode(shared_repo.path(), StorageMode::Shared, false)
            .await
            .unwrap();
    assert_eq!(shared_paths.mode, StorageMode::Shared);
    assert!(shared_repo.path().join("factory.toml").exists());

    // Write personal override changing only worker.default
    std::fs::create_dir_all(shared_paths.local_override_path.parent().unwrap()).unwrap();
    std::fs::write(
        &shared_paths.local_override_path,
        "[worker]\ndefault = \"claude\"\n",
    )
    .unwrap();

    let resolved = resolve_repo_paths(shared_repo.path()).unwrap();
    let merged_cfg = FactoryConfig::load_for_paths(&resolved).unwrap();
    assert_eq!(merged_cfg.worker.default, "claude");
    assert_eq!(merged_cfg.factory.base_branch, "main");

    // 2. Private repo that gets deleted from disk -> clean_global detects & prunes it
    let doomed_repo = init_clean_repo();
    let doomed_paths =
        FactoryEngine::init_repo_with_mode(doomed_repo.path(), StorageMode::Private, false)
            .await
            .unwrap();
    std::fs::write(doomed_paths.cache_dir.join("logs").join("dummy.log"), "x").unwrap();
    let doomed_key = doomed_paths.repo_key.clone();
    drop(doomed_repo); // Deletes repo from disk!

    // Dry run flags missing repo without deleting
    let dry = clean_global_in(
        &data_root,
        &cache_root,
        GlobalCleanOptions {
            dry_run: true,
            all_logs: false,
            prune_missing: true,
        },
    )
    .await
    .unwrap();
    let doomed_entry = dry.repos.iter().find(|r| r.repo_key == doomed_key).unwrap();
    assert!(doomed_entry.missing);
    assert!(doomed_entry.pruned_repo);
    assert!(doomed_entry.reclaimed_bytes > 0);
    assert!(doomed_paths.data_dir.exists());
    assert!(doomed_paths.cache_dir.exists());

    // Real prune deletes doomed repo's data & cache while keeping shared_repo intact
    let pruned = clean_global_in(
        &data_root,
        &cache_root,
        GlobalCleanOptions {
            dry_run: false,
            all_logs: false,
            prune_missing: true,
        },
    )
    .await
    .unwrap();
    assert!(pruned.total_reclaimed_bytes > 0);
    assert!(!doomed_paths.data_dir.exists());
    assert!(!doomed_paths.cache_dir.exists());
    assert!(shared_paths.data_dir.exists());

    clear_env_dirs();
}

#[tokio::test]
async fn smart_init_and_refresh_detect_stack_checks_without_overwriting_custom_worker() {
    let _guard = ENV_LOCK.lock().await;
    let xdg = TempDir::new().unwrap();
    let data_root = xdg.path().join("data");
    let cache_root = xdg.path().join("cache");
    set_env_dirs(&data_root, &cache_root);

    // 1. Start on an empty greenfield repo
    let repo = init_clean_repo();
    let init = FactoryEngine::init_repo_smart(
        repo.path(),
        InitOptions {
            mode: StorageMode::Private,
            force: false,
            refresh: false,
            worker: Some("codex".to_string()),
        },
    )
    .await
    .unwrap();
    assert!(init.has_commits);
    assert_eq!(init.selected_worker, "codex");
    assert!(init.detected_stacks.is_empty());
    assert!(init.added_checks.is_empty());

    // 2. Simulate greenfield bootstrap landing package.json + pnpm-lock.yaml
    std::fs::write(
        repo.path().join("pnpm-lock.yaml"),
        "lockfileVersion: '9.0'\n",
    )
    .unwrap();
    std::fs::write(
        repo.path().join("package.json"),
        r#"{"scripts": {"typecheck": "tsc --noEmit", "test": "vitest run"}}"#,
    )
    .unwrap();

    // 3. Refresh appends newly detected checks while preserving `worker.default = "codex"`
    let refreshed = FactoryEngine::init_repo_smart(
        repo.path(),
        InitOptions {
            mode: StorageMode::Private,
            force: false,
            refresh: true,
            worker: None,
        },
    )
    .await
    .unwrap();
    assert!(refreshed.refreshed);
    assert_eq!(refreshed.selected_worker, "codex");
    assert_eq!(refreshed.detected_stacks, vec!["node (pnpm)"]);
    assert_eq!(refreshed.added_checks.len(), 2);

    let cfg = FactoryConfig::load_from_repo(repo.path()).unwrap();
    assert_eq!(cfg.worker.default, "codex");
    assert_eq!(cfg.verification.checks.len(), 2);
    assert_eq!(cfg.verification.checks[0].command, "pnpm run typecheck");
    assert_eq!(cfg.verification.checks[1].command, "pnpm test");

    // 4. Running --refresh again is idempotent (0 duplicate checks added)
    let refreshed_again = FactoryEngine::init_repo_smart(
        repo.path(),
        InitOptions {
            mode: StorageMode::Private,
            force: false,
            refresh: true,
            worker: None,
        },
    )
    .await
    .unwrap();
    assert!(refreshed_again.added_checks.is_empty());

    clear_env_dirs();
}
