use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use factory_core::{
    CheckSpec, CleanOptions, FactoryConfig, FactoryEngine, FactoryError, FactoryEvent,
    GitWorktreeSandbox, IntegrationMode, Sandbox, TaskStatus, WorkSpec, WorkerKind, WorkerProfile,
    validate_dependency_graph,
};
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) {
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
}

fn init_temp_git_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "Factory Test"]);
    git(dir.path(), &["config", "user.email", "test@factory.local"]);

    std::fs::write(
        dir.path().join("AGENTS.md"),
        "Always write clean, minimal files.",
    )
    .unwrap();
    std::fs::write(dir.path().join("README.md"), "# Demo Repo\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), "/.factory\n").unwrap();

    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "initial commit"]);
    dir
}

fn scripted_profile(unix_sh: &str, windows_ps: &str) -> WorkerProfile {
    if cfg!(windows) {
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("powershell".to_string()),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                windows_ps.to_string(),
            ],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    } else {
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), unix_sh.to_string()],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    }
}

#[tokio::test]
async fn closed_loop_retry_with_holdout_isolation_and_auto_merge() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = false;
    cfg.integration.mode = IntegrationMode::LocalMerge;
    cfg.worker.default = "scripted".to_string();

    // Scripted worker:
    // - Verifies FACTORY_HOLDOUT_DIR is NOT leaked into worker environment
    // - Verifies AGENTS.md steering rule was injected into prompt
    // - Attempt 1 writes wrong value -> fails holdout check
    // - Attempt 2 reads feedback in prompt and writes expected value -> passes
    let unix_script = r#"
set -e
if [ -n "$FACTORY_HOLDOUT_DIR" ]; then
  echo "LEAK: FACTORY_HOLDOUT_DIR should never be exposed to worker" >&2
  exit 99
fi
grep -q "Always write clean, minimal files." "$FACTORY_PROMPT_FILE"
if [ "$FACTORY_ATTEMPT" = "1" ]; then
  echo "hello wrong" > hello.txt
else
  grep -q "expected 'hello factory'" "$FACTORY_PROMPT_FILE"
  echo "hello factory" > hello.txt
fi
"#;
    let windows_script = r#"
$ErrorActionPreference = 'Stop'
if ($env:FACTORY_HOLDOUT_DIR) {
  [Console]::Error.WriteLine('LEAK: FACTORY_HOLDOUT_DIR should never be exposed to worker')
  exit 99
}
$prompt = [IO.File]::ReadAllText($env:FACTORY_PROMPT_FILE)
if (-not $prompt.Contains('Always write clean, minimal files.')) { exit 2 }
$target = Join-Path (Get-Location) 'hello.txt'
if ($env:FACTORY_ATTEMPT -eq '1') {
  [IO.File]::WriteAllText($target, "hello wrong`n")
} else {
  if (-not $prompt.Contains("expected 'hello factory'")) { exit 3 }
  [IO.File]::WriteAllText($target, "hello factory`n")
}
"#;

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        scripted_profile(unix_script, windows_script),
    );

    // Repo check: hello.txt must exist
    cfg.verification.checks.push(CheckSpec {
        name: "file-exists".to_string(),
        command: if cfg!(windows) {
            "if not exist hello.txt exit /b 1".to_string()
        } else {
            "test -f hello.txt".to_string()
        },
        timeout_secs: 30,
        overlay_files: vec![],
    });

    // Holdout check stored outside repo tree (in .factory/holdouts)
    let holdout_dir = cfg.holdout_dir(repo.path());
    std::fs::create_dir_all(&holdout_dir).unwrap();
    if cfg!(windows) {
        std::fs::write(
            holdout_dir.join("verify_greeting.ps1"),
            r#"$content = [IO.File]::ReadAllText((Join-Path (Get-Location) 'hello.txt')).Trim()
if ($content -ne 'hello factory') {
  [Console]::Error.WriteLine("expected 'hello factory', got '$content'")
  exit 1
}
"#,
        )
        .unwrap();
        cfg.verification.holdout_checks.push(CheckSpec {
            name: "greeting-acceptance".to_string(),
            command: r#"powershell -NoProfile -NonInteractive -File "%FACTORY_HOLDOUT_DIR%\verify_greeting.ps1""#.to_string(),
            timeout_secs: 30,
            overlay_files: vec![],
        });
    } else {
        std::fs::write(
            holdout_dir.join("verify_greeting.sh"),
            r#"#!/bin/sh
if [ "$(cat hello.txt)" != "hello factory" ]; then
  echo "expected 'hello factory', got '$(cat hello.txt)'" >&2
  exit 1
fi
"#,
        )
        .unwrap();
        cfg.verification.holdout_checks.push(CheckSpec {
            name: "greeting-acceptance".to_string(),
            command: "sh \"$FACTORY_HOLDOUT_DIR/verify_greeting.sh\"".to_string(),
            timeout_secs: 30,
            overlay_files: vec![],
        });
    }

    cfg.save_to_repo(repo.path()).unwrap();
    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    let item = engine
        .enqueue(WorkSpec {
            id: Some("add-hello".to_string()),
            title: "Create hello.txt".to_string(),
            description: "Write the required greeting into hello.txt.".to_string(),
            acceptance_criteria: vec!["hello.txt exists with the right greeting".to_string()],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: Some(3),
            timeout_secs: Some(30),
            require_approval: None,
            holdout_checks: vec![],
        })
        .unwrap();

    let finished = engine.run_task(&item.id).await.unwrap();
    assert_eq!(finished.status, TaskStatus::Done);
    assert_eq!(finished.current_attempt, 2);

    // Merged cleanly into main
    let content = std::fs::read_to_string(repo.path().join("hello.txt")).unwrap();
    assert_eq!(content.trim(), "hello factory");

    // Worktree cleaned up
    assert!(!finished.worktree_path.unwrap().exists());

    // Telemetry recorded both attempts
    let attempts = engine.list_attempts(&item.id).unwrap();
    assert_eq!(attempts.len(), 2);
}

#[tokio::test]
async fn human_gate_reject_feedback_and_approve_flow() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = true;
    cfg.worker.default = "scripted".to_string();

    let unix_script = r#"
set -e
if grep -q "Use uppercase" "$FACTORY_PROMPT_FILE"; then
  echo "VERSION=V2" > version.txt
else
  echo "version=v1" > version.txt
fi
"#;
    let windows_script = r#"
$ErrorActionPreference = 'Stop'
$prompt = [IO.File]::ReadAllText($env:FACTORY_PROMPT_FILE)
$target = Join-Path (Get-Location) 'version.txt'
if ($prompt.Contains('Use uppercase')) {
  [IO.File]::WriteAllText($target, "VERSION=V2`n")
} else {
  [IO.File]::WriteAllText($target, "version=v1`n")
}
"#;

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        scripted_profile(unix_script, windows_script),
    );

    cfg.verification.checks.push(CheckSpec {
        name: "version-file".to_string(),
        command: if cfg!(windows) {
            "if not exist version.txt exit /b 1".to_string()
        } else {
            "test -s version.txt".to_string()
        },
        timeout_secs: 30,
        overlay_files: vec![],
    });

    cfg.save_to_repo(repo.path()).unwrap();
    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    let task = engine
        .enqueue(WorkSpec {
            id: Some("set-version".to_string()),
            title: "Add version.txt".to_string(),
            description: "Create version.txt".to_string(),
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

    // First run pauses at Human Gate
    let paused = engine.run_task(&task.id).await.unwrap();
    assert_eq!(paused.status, TaskStatus::AwaitingApproval);
    assert!(!repo.path().join("version.txt").exists());

    let diff = engine.diff(&task.id).await.unwrap();
    assert!(diff.contains("version=v1"));

    // Human rejects with feedback -> re-queued
    let rejected = engine.reject(&task.id, "Use uppercase VERSION=V2").unwrap();
    assert_eq!(rejected.status, TaskStatus::Queued);

    // Second run applies human feedback and pauses again for approval
    let paused2 = engine.run_task(&task.id).await.unwrap();
    assert_eq!(paused2.status, TaskStatus::AwaitingApproval);
    let diff2 = engine.diff(&task.id).await.unwrap();
    assert!(diff2.contains("VERSION=V2"));

    // Human approves -> integrates into main
    let done = engine.approve(&task.id).await.unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    let merged = std::fs::read_to_string(repo.path().join("version.txt")).unwrap();
    assert_eq!(merged.trim(), "VERSION=V2");
}

#[tokio::test]
async fn dependency_dag_executes_in_order_during_queue_drain() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = false;
    cfg.worker.default = "dag-worker".to_string();

    let unix_script = r#"
set -e
if [ "$FACTORY_TASK_ID" = "step-a" ]; then
  echo "base-artifact" > base.txt
elif [ "$FACTORY_TASK_ID" = "step-b" ]; then
  test -f base.txt
  printf "%s+derived\n" "$(cat base.txt)" > derived.txt
fi
"#;
    let windows_script = r#"
$ErrorActionPreference = 'Stop'
$basePath = Join-Path (Get-Location) 'base.txt'
$derivedPath = Join-Path (Get-Location) 'derived.txt'
if ($env:FACTORY_TASK_ID -eq 'step-a') {
  [IO.File]::WriteAllText($basePath, "base-artifact`n")
} elseif ($env:FACTORY_TASK_ID -eq 'step-b') {
  if (-not (Test-Path $basePath)) { exit 1 }
  $base = [IO.File]::ReadAllText($basePath).Trim()
  [IO.File]::WriteAllText($derivedPath, "$base+derived`n")
}
"#;

    cfg.worker.profiles.insert(
        "dag-worker".to_string(),
        scripted_profile(unix_script, windows_script),
    );

    cfg.save_to_repo(repo.path()).unwrap();
    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    // Enqueue upstream task A before dependent task B; drain_queue(2) still verifies
    // step-b waits for step-a to finish despite concurrency=2.
    engine
        .enqueue(WorkSpec {
            id: Some("step-a".to_string()),
            title: "Build base artifact".to_string(),
            description: "Create base.txt".to_string(),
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

    engine
        .enqueue(WorkSpec {
            id: Some("step-b".to_string()),
            title: "Build derived artifact".to_string(),
            description: "Requires base.txt from step-a".to_string(),
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec!["step-a".to_string()],
            max_attempts: Some(2),
            timeout_secs: Some(30),
            require_approval: None,
            holdout_checks: vec![],
        })
        .unwrap();

    let results = engine.drain_queue(2).await.unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|t| t.status == TaskStatus::Done));

    let derived = std::fs::read_to_string(repo.path().join("derived.txt")).unwrap();
    assert_eq!(derived.trim(), "base-artifact+derived");
}

#[tokio::test]
async fn enqueue_rejects_invalid_task_id_without_inserting_into_sqlite() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.save_to_repo(repo.path()).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    for bad_id in [
        "../escape",
        "_engine",
        "foo/bar",
        "UpperCase",
        "-leading",
        "",
    ] {
        let err = engine
            .enqueue(WorkSpec {
                id: Some(bad_id.to_string()),
                title: "Malicious task".to_string(),
                description: "Should never be persisted".to_string(),
                acceptance_criteria: vec![],
                base_branch: None,
                worker: None,
                depends_on: vec![],
                max_attempts: None,
                timeout_secs: None,
                require_approval: None,
                holdout_checks: vec![],
            })
            .expect_err(&format!("enqueue should reject invalid id `{bad_id}`"));

        assert!(
            matches!(err, FactoryError::InvalidTaskId(_)),
            "expected InvalidTaskId for `{bad_id}`, got {err:?}"
        );
        assert!(
            engine.list_events(bad_id).unwrap().is_empty(),
            "no events should be recorded for rejected id `{bad_id}`"
        );
    }

    assert!(
        engine.list_tasks().unwrap().is_empty(),
        "SQLite tasks table must remain empty after rejected enqueues"
    );
}

#[tokio::test]
async fn store_and_sandbox_reject_invalid_task_ids_defense_in_depth() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.save_to_repo(repo.path()).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let sandbox = GitWorktreeSandbox::new(repo.path().to_path_buf(), &cfg);

    // Construct a valid WorkItem and then tamper with its id to test lower layers directly.
    let mut tampered = WorkSpec {
        id: Some("valid-id".to_string()),
        title: "Tampered".to_string(),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: vec![],
        max_attempts: None,
        timeout_secs: None,
        require_approval: None,
        holdout_checks: vec![],
    }
    .try_into_work_item(&cfg)
    .unwrap();

    for bad_id in ["../escape", "_engine", "-leading", "foo/bar"] {
        tampered.id = bad_id.to_string();

        let store_err = engine
            .store()
            .insert_task(&tampered)
            .expect_err(&format!("insert_task should reject `{bad_id}`"));
        assert!(matches!(store_err, FactoryError::InvalidTaskId(_)));

        let sandbox_err = sandbox
            .prepare(&tampered)
            .await
            .expect_err(&format!("sandbox.prepare should reject `{bad_id}`"));
        assert!(matches!(sandbox_err, FactoryError::InvalidTaskId(_)));
    }

    assert!(engine.store().list_tasks().unwrap().is_empty());
    assert!(!cfg.worktrees_dir(repo.path()).exists());
}

fn simple_spec(id: &str, depends_on: Vec<&str>) -> WorkSpec {
    WorkSpec {
        id: Some(id.to_string()),
        title: format!("Task {id}"),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: depends_on.into_iter().map(String::from).collect(),
        max_attempts: Some(1),
        timeout_secs: Some(30),
        require_approval: Some(false),
        holdout_checks: vec![],
    }
}

#[tokio::test]
async fn enqueue_validates_dag_dependencies_and_deduplicates() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.save_to_repo(repo.path()).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    // 1. Invalid dependency ID rejected
    let err = engine
        .enqueue(simple_spec("task-1", vec!["../escape"]))
        .unwrap_err();
    assert!(matches!(err, FactoryError::InvalidTaskId(_)));
    assert!(engine.list_tasks().unwrap().is_empty());

    // 2. Self-dependency rejected
    let err = engine
        .enqueue(simple_spec("self-loop", vec!["self-loop"]))
        .unwrap_err();
    assert!(matches!(err, FactoryError::InvalidDependency(_)));
    assert!(engine.list_tasks().unwrap().is_empty());

    // 3. Unknown dependency rejected
    let err = engine
        .enqueue(simple_spec("child", vec!["missing-parent"]))
        .unwrap_err();
    assert!(matches!(err, FactoryError::InvalidDependency(_)));
    assert!(engine.list_tasks().unwrap().is_empty());

    // 4. Valid tasks & deduplication preserving order
    engine.enqueue(simple_spec("step-a", vec![])).unwrap();
    engine.enqueue(simple_spec("step-b", vec![])).unwrap();
    let combined = engine
        .enqueue(simple_spec(
            "step-c",
            vec!["step-b", "step-a", "step-b", "step-a"],
        ))
        .unwrap();
    assert_eq!(combined.depends_on, vec!["step-b", "step-a"]);
    assert_eq!(
        engine.get_task("step-c").unwrap().depends_on,
        vec!["step-b", "step-a"]
    );
    assert!(engine.validate_dependency_graph().is_ok());

    // 5. Cycle detection during enqueue (seed a forward edge directly into store, then try closing the cycle)
    let mut seed = simple_spec("cycle-a", vec!["cycle-b"])
        .try_into_work_item(&cfg)
        .unwrap();
    seed.depends_on = vec!["cycle-b".to_string()];
    engine.store().insert_task(&seed).unwrap();

    let err = engine
        .enqueue(simple_spec("cycle-b", vec!["cycle-a"]))
        .unwrap_err();
    assert!(
        matches!(err, FactoryError::DependencyCycle(ref msg) if msg.contains("cycle-a") && msg.contains("cycle-b")),
        "expected DependencyCycle, got {err:?}"
    );
    assert!(matches!(
        engine.get_task("cycle-b"),
        Err(FactoryError::NotFound(_))
    ));

    // Also verify validate_dependency_graph helper detects a persisted cycle
    let seed_b = simple_spec("cycle-b", vec!["cycle-a"])
        .try_into_work_item(&cfg)
        .unwrap();
    engine.store().insert_task(&seed_b).unwrap();
    assert!(matches!(
        engine.validate_dependency_graph(),
        Err(FactoryError::DependencyCycle(_))
    ));
    assert!(matches!(
        validate_dependency_graph(&engine.list_tasks().unwrap()),
        Err(FactoryError::DependencyCycle(_))
    ));
}

#[tokio::test]
async fn concurrent_run_task_claims_atomically() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = false;
    cfg.worker.default = "slow-worker".to_string();
    cfg.worker.profiles.insert(
        "slow-worker".to_string(),
        scripted_profile(
            "sleep 0.2 && echo done > output.txt",
            "Start-Sleep -Milliseconds 200; [IO.File]::WriteAllText((Join-Path (Get-Location) 'output.txt'), \"done`n\")",
        ),
    );
    cfg.save_to_repo(repo.path()).unwrap();

    let engine1 = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let engine2 = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    engine1.enqueue(simple_spec("single-run", vec![])).unwrap();

    let (r1, r2) = tokio::join!(
        engine1.run_task("single-run"),
        engine2.run_task("single-run")
    );

    let (ok_item, err) = match (r1, r2) {
        (Ok(item), Err(err)) | (Err(err), Ok(item)) => (item, err),
        (Ok(_), Ok(_)) => panic!("both concurrent run_task calls succeeded; atomic claim failed"),
        (Err(e1), Err(e2)) => panic!("both concurrent run_task calls failed: {e1:?}, {e2:?}"),
    };

    assert_eq!(ok_item.status, TaskStatus::Done);
    assert_eq!(ok_item.current_attempt, 1);
    assert!(
        matches!(err, FactoryError::InvalidTransition { .. }),
        "expected InvalidTransition for losing contender, got {err:?}"
    );
}

#[tokio::test]
async fn watch_lockfile_enforces_exclusivity_and_recovers_stale_lock() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.save_to_repo(repo.path()).unwrap();

    let engine1 = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let engine2 = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let lock_path = cfg.watch_lock_path(repo.path());

    // 1. Live concurrent watch conflict + automatic cleanup on shutdown
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let watch_handle = tokio::spawn({
        let engine1 = engine1.clone();
        async move {
            engine1
                .watch(1, Duration::from_millis(50), async {
                    let _ = rx.await;
                })
                .await
        }
    });

    // Wait briefly for lockfile to appear
    for _ in 0..40 {
        if lock_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        lock_path.exists(),
        "watch should create .factory/watch.lock"
    );
    let pid_text = std::fs::read_to_string(&lock_path).unwrap();
    assert_eq!(pid_text.trim(), std::process::id().to_string());

    // Second concurrent watcher must fail cleanly
    let conflict = engine2
        .watch(1, Duration::from_millis(50), std::future::pending())
        .await
        .unwrap_err();
    assert!(
        matches!(conflict, FactoryError::WatchLock(ref msg) if msg.contains("already running")),
        "expected WatchLock conflict error, got {conflict:?}"
    );
    assert!(
        lock_path.exists(),
        "rejected watcher must not remove active lockfile"
    );

    // Shut down first watcher -> lockfile removed automatically
    let _ = tx.send(());
    watch_handle.await.unwrap().unwrap();
    assert!(
        !lock_path.exists(),
        "watch lockfile should be removed after normal shutdown"
    );

    // 2. Stale lockfile from dead PID is cleaned up and replaced
    let mut dead_child = if cfg!(windows) {
        Command::new("cmd")
            .args(["/C", "exit /b 0"])
            .spawn()
            .unwrap()
    } else {
        Command::new("sh").args(["-c", "exit 0"]).spawn().unwrap()
    };
    let dead_pid = dead_child.id();
    let _ = dead_child.wait();

    std::fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    std::fs::write(&lock_path, format!("{dead_pid}\n")).unwrap();

    engine1
        .watch(1, Duration::from_millis(20), async {
            tokio::time::sleep(Duration::from_millis(30)).await;
        })
        .await
        .expect("watch should recover from stale lockfile");
    assert!(
        !lock_path.exists(),
        "recovered watch lockfile should be removed on exit"
    );
}

#[tokio::test]
async fn drain_queue_records_engine_blocked_events_for_failed_and_cancelled_dependencies() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = false;
    cfg.worker.default = "scripted".to_string();

    let unix_script = r#"
if [ "$FACTORY_TASK_ID" = "fail-root" ]; then
  echo "intentional failure" >&2
  exit 1
fi
echo "ok" > "$FACTORY_TASK_ID.txt"
"#;
    let windows_script = r#"
if ($env:FACTORY_TASK_ID -eq 'fail-root') {
  [Console]::Error.WriteLine('intentional failure')
  exit 1
}
[IO.File]::WriteAllText((Join-Path (Get-Location) "$($env:FACTORY_TASK_ID).txt"), "ok`n")
"#;

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        scripted_profile(unix_script, windows_script),
    );
    cfg.save_to_repo(repo.path()).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    // Branch 1: fail-root -> blocked-direct -> blocked-transitive
    engine.enqueue(simple_spec("fail-root", vec![])).unwrap();
    engine
        .enqueue(simple_spec("blocked-direct", vec!["fail-root"]))
        .unwrap();
    engine
        .enqueue(simple_spec("blocked-transitive", vec!["blocked-direct"]))
        .unwrap();

    // Branch 2: cancelled-root -> blocked-by-cancel
    engine
        .enqueue(simple_spec("cancelled-root", vec![]))
        .unwrap();
    engine.cancel("cancelled-root").await.unwrap();
    engine
        .enqueue(simple_spec("blocked-by-cancel", vec!["cancelled-root"]))
        .unwrap();

    // Branch 3: approval-root (requires approval) -> waiting-on-approval (NOT failed/cancelled)
    let mut approval_root = simple_spec("approval-root", vec![]);
    approval_root.require_approval = Some(true);
    engine.enqueue(approval_root).unwrap();
    engine
        .enqueue(simple_spec("waiting-on-approval", vec!["approval-root"]))
        .unwrap();

    let _completed = engine.drain_queue(2).await.unwrap();

    assert_eq!(
        engine.get_task("fail-root").unwrap().status,
        TaskStatus::Failed
    );
    assert_eq!(
        engine.get_task("approval-root").unwrap().status,
        TaskStatus::AwaitingApproval
    );

    // Direct dependency failed
    let direct_events = engine.list_events("blocked-direct").unwrap();
    assert!(
        direct_events
            .iter()
            .any(|e| e.event_type == "engine.blocked" && e.message.contains("fail-root")),
        "expected engine.blocked event for blocked-direct, got {direct_events:?}"
    );

    // Transitive dependency failed
    let transitive_events = engine.list_events("blocked-transitive").unwrap();
    assert!(
        transitive_events
            .iter()
            .any(|e| e.event_type == "engine.blocked" && e.message.contains("fail-root")),
        "expected engine.blocked event for blocked-transitive, got {transitive_events:?}"
    );

    // Dependency cancelled
    let cancel_events = engine.list_events("blocked-by-cancel").unwrap();
    assert!(
        cancel_events
            .iter()
            .any(|e| e.event_type == "engine.blocked" && e.message.contains("cancelled-root")),
        "expected engine.blocked event for blocked-by-cancel, got {cancel_events:?}"
    );

    // Waiting on AwaitingApproval should NOT emit engine.blocked
    let approval_wait_events = engine.list_events("waiting-on-approval").unwrap();
    assert!(
        !approval_wait_events
            .iter()
            .any(|e| e.event_type == "engine.blocked"),
        "task waiting on AwaitingApproval should not be marked engine.blocked: {approval_wait_events:?}"
    );
}

#[tokio::test]
async fn event_listener_receives_lifecycle_events_during_task_run_and_approval() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = true;
    cfg.worker.default = "scripted".to_string();

    let unix_script = r#"
set -e
if [ "$FACTORY_ATTEMPT" = "1" ]; then
  echo "bad" > artifact.txt
else
  echo "good" > artifact.txt
fi
"#;
    let windows_script = r#"
$ErrorActionPreference = 'Stop'
$target = Join-Path (Get-Location) 'artifact.txt'
if ($env:FACTORY_ATTEMPT -eq '1') {
  [IO.File]::WriteAllText($target, "bad`n")
} else {
  [IO.File]::WriteAllText($target, "good`n")
}
"#;

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        scripted_profile(unix_script, windows_script),
    );
    cfg.verification.checks.push(CheckSpec {
        name: "artifact-good".to_string(),
        command: if cfg!(windows) {
            r#"powershell -NoProfile -NonInteractive -Command "if ([IO.File]::ReadAllText((Join-Path (Get-Location) 'artifact.txt')).Trim() -ne 'good') { exit 1 }""#.to_string()
        } else {
            "test \"$(cat artifact.txt)\" = \"good\"".to_string()
        },
        timeout_secs: 30,
        overlay_files: vec![],
    });
    cfg.save_to_repo(repo.path()).unwrap();

    let observed: Arc<Mutex<Vec<FactoryEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let observed_clone = Arc::clone(&observed);

    let engine = FactoryEngine::open(repo.path().to_path_buf())
        .unwrap()
        .with_event_listener(Arc::new(move |ev: &FactoryEvent| {
            observed_clone.lock().unwrap().push(ev.clone());
        }));

    engine
        .enqueue(WorkSpec {
            id: Some("obs-task".to_string()),
            title: "Observable task".to_string(),
            description: "Write artifact.txt".to_string(),
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: Some(2),
            timeout_secs: Some(30),
            require_approval: Some(true),
            holdout_checks: vec![],
        })
        .unwrap();

    let paused = engine.run_task("obs-task").await.unwrap();
    assert_eq!(paused.status, TaskStatus::AwaitingApproval);

    let done = engine.approve("obs-task").await.unwrap();
    assert_eq!(done.status, TaskStatus::Done);

    let events = observed.lock().unwrap().clone();
    let event_types: Vec<&str> = events.iter().map(|e| e.event_type.as_str()).collect();
    assert_eq!(
        event_types,
        vec![
            "task.queued",
            "sandbox.ready",
            "worker.started",
            "worker.completed",
            "verification.failed",
            "sandbox.ready",
            "worker.started",
            "worker.completed",
            "verification.passed",
            "gate.awaiting_approval",
            "gate.approved",
            "task.done",
        ]
    );
    assert!(events.iter().all(|e| e.task_id == "obs-task" && e.id > 0));

    // Observed events match persisted SQLite events
    let persisted = engine.list_events("obs-task").unwrap();
    assert_eq!(persisted.len(), events.len());
    for (p, o) in persisted.iter().zip(events.iter()) {
        assert_eq!(p.id, o.id);
        assert_eq!(p.event_type, o.event_type);
        assert_eq!(p.message, o.message);
    }
}

#[tokio::test]
async fn engine_clean_removes_terminal_and_orphaned_worktrees_and_prunes_git_metadata() {
    let repo = init_temp_git_repo();

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.integration.cleanup_worktree = false;
    cfg.worker.default = "scripted".to_string();
    cfg.worker.profiles.insert(
        "scripted".to_string(),
        scripted_profile(
            r#"
if [ "$FACTORY_TASK_ID" = "failed-task" ]; then
  echo "boom" >&2
  exit 1
fi
echo "$FACTORY_TASK_ID" > "$FACTORY_TASK_ID.txt"
"#,
            r#"
if ($env:FACTORY_TASK_ID -eq 'failed-task') {
  [Console]::Error.WriteLine('boom')
  exit 1
}
[IO.File]::WriteAllText((Join-Path (Get-Location) "$($env:FACTORY_TASK_ID).txt"), "$($env:FACTORY_TASK_ID)`n")
"#,
        ),
    );
    cfg.save_to_repo(repo.path()).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    // 1. Done task (leaves worktree behind because cleanup_worktree = false)
    engine.enqueue(simple_spec("done-task", vec![])).unwrap();
    let done = engine.run_task("done-task").await.unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    let done_wt = done.worktree_path.clone().unwrap();
    assert!(done_wt.exists());

    // 2. AwaitingApproval task (active -> must be preserved)
    let mut awaiting_spec = simple_spec("awaiting-task", vec![]);
    awaiting_spec.require_approval = Some(true);
    engine.enqueue(awaiting_spec).unwrap();
    let awaiting = engine.run_task("awaiting-task").await.unwrap();
    assert_eq!(awaiting.status, TaskStatus::AwaitingApproval);
    let awaiting_wt = awaiting.worktree_path.clone().unwrap();
    assert!(awaiting_wt.exists());

    // 3. Failed task (preserved so operator can inspect diff or retry)
    engine.enqueue(simple_spec("failed-task", vec![])).unwrap();
    let failed = engine.run_task("failed-task").await.unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    let failed_wt = failed.worktree_path.clone().unwrap();
    assert!(failed_wt.exists());

    // 4. Orphaned git worktree with no SQLite row + orphaned log directory
    let orphan_wt = cfg.worktrees_dir(repo.path()).join("orphan-task");
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-b",
            "factory/orphan-task",
            orphan_wt.to_str().unwrap(),
            "main",
        ],
    );
    let orphan_log = cfg.logs_dir(repo.path()).join("orphan-task");
    std::fs::create_dir_all(&orphan_log).unwrap();
    std::fs::write(orphan_log.join("attempt-1.log"), "orphan log").unwrap();

    // Dry run reports removable worktrees without deleting anything
    let dry = engine
        .clean(CleanOptions {
            dry_run: true,
            all_logs: false,
        })
        .await
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(
        dry.removed_worktrees,
        vec![done_wt.clone(), orphan_wt.clone()]
    );
    assert!(dry.removed_logs.is_empty());
    assert_eq!(dry.skipped_active, vec!["awaiting-task", "failed-task"]);
    assert!(done_wt.exists());
    assert!(orphan_wt.exists());

    // Real cleanup deletes done + orphan worktrees and prunes git worktree metadata
    let cleaned = engine
        .clean(CleanOptions {
            dry_run: false,
            all_logs: false,
        })
        .await
        .unwrap();
    assert!(!cleaned.dry_run);
    assert_eq!(
        cleaned.removed_worktrees,
        vec![done_wt.clone(), orphan_wt.clone()]
    );
    assert!(cleaned.removed_logs.is_empty());
    assert_eq!(cleaned.skipped_active, vec!["awaiting-task", "failed-task"]);
    assert!(!done_wt.exists());
    assert!(!orphan_wt.exists());
    assert!(awaiting_wt.exists());
    assert!(failed_wt.exists());

    // Verify `git worktree list` no longer has done-task or orphan-task
    let wt_list = Command::new("git")
        .args(["worktree", "list"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    let wt_stdout = String::from_utf8_lossy(&wt_list.stdout);
    assert!(
        !wt_stdout.contains("done-task"),
        "git worktree list still mentions done-task: {wt_stdout}"
    );
    assert!(
        !wt_stdout.contains("orphan-task"),
        "git worktree list still mentions orphan-task: {wt_stdout}"
    );
    assert!(wt_stdout.contains("awaiting-task"));
    assert!(wt_stdout.contains("failed-task"));

    // Real cleanup with all_logs removes logs for done + orphan, preserving awaiting + failed
    let cleaned_logs = engine
        .clean(CleanOptions {
            dry_run: false,
            all_logs: true,
        })
        .await
        .unwrap();
    assert!(cleaned_logs.removed_worktrees.is_empty());
    assert_eq!(
        cleaned_logs.removed_logs,
        vec![
            cfg.logs_dir(repo.path()).join("done-task"),
            orphan_log.clone()
        ]
    );
    assert_eq!(
        cleaned_logs.skipped_active,
        vec!["awaiting-task", "failed-task"]
    );
    assert!(!cfg.logs_dir(repo.path()).join("done-task").exists());
    assert!(!orphan_log.exists());
    assert!(cfg.logs_dir(repo.path()).join("awaiting-task").exists());
    assert!(cfg.logs_dir(repo.path()).join("failed-task").exists());
}
