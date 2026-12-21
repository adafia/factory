use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use factory_core::{
    CheckSpec, FactoryConfig, FactoryEngine, FactoryError, GitWorktreeSandbox, IntegrationMode,
    Sandbox, TaskStatus, WorkSpec, WorkerKind, WorkerProfile,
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
    let worker_script = r#"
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

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), worker_script.to_string()],
            env: HashMap::new(),
            timeout_secs: Some(30),
        },
    );

    // Repo check: hello.txt must exist
    cfg.verification.checks.push(CheckSpec {
        name: "file-exists".to_string(),
        command: "test -f hello.txt".to_string(),
        timeout_secs: 30,
    });

    // Holdout check stored outside repo tree (in .factory/holdouts)
    let holdout_dir = cfg.holdout_dir(repo.path());
    std::fs::create_dir_all(&holdout_dir).unwrap();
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
    });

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

    let worker_script = r#"
set -e
if grep -q "Use uppercase" "$FACTORY_PROMPT_FILE"; then
  echo "VERSION=V2" > version.txt
else
  echo "version=v1" > version.txt
fi
"#;

    cfg.worker.profiles.insert(
        "scripted".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), worker_script.to_string()],
            env: HashMap::new(),
            timeout_secs: Some(30),
        },
    );

    cfg.verification.checks.push(CheckSpec {
        name: "version-file".to_string(),
        command: "test -s version.txt".to_string(),
        timeout_secs: 30,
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

    let worker_script = r#"
set -e
if [ "$FACTORY_TASK_ID" = "step-a" ]; then
  echo "base-artifact" > base.txt
elif [ "$FACTORY_TASK_ID" = "step-b" ]; then
  test -f base.txt
  printf "%s+derived\n" "$(cat base.txt)" > derived.txt
fi
"#;

    cfg.worker.profiles.insert(
        "dag-worker".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), worker_script.to_string()],
            env: HashMap::new(),
            timeout_secs: Some(30),
        },
    );

    cfg.save_to_repo(repo.path()).unwrap();
    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();

    // Enqueue dependent task B BEFORE task A to verify DAG scheduling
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

    for bad_id in ["../escape", "_engine", "foo/bar", "UpperCase", "-leading", ""] {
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
