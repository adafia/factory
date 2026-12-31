use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use factory_core::{
    CheckSpec, FactoryConfig, FactoryEngine, HoldoutOverlay, QaAnswer, ShellVerifier, StorageMode,
    TaskStatus, Verifier, WorkSpec, WorkerKind, WorkerProfile, analyze_story, commit_intake_plan,
    synthesize_plan,
};
use tempfile::TempDir;
use tokio::sync::Mutex;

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
    git(dir.path(), &["config", "user.name", "Intake Test"]);
    git(dir.path(), &["config", "user.email", "intake@example.org"]);
    std::fs::write(dir.path().join("README.md"), "# Demo App\n").unwrap();
    git(dir.path(), &["add", "README.md"]);
    git(dir.path(), &["commit", "-m", "chore: initial commit"]);
    dir
}

#[tokio::test]
async fn holdout_overlay_mounts_verifies_cleans_up_and_blocks_unsafe_paths() {
    let dir = TempDir::new().unwrap();
    let workdir = dir.path().join("worktree");
    std::fs::create_dir_all(&workdir).unwrap();
    std::fs::write(workdir.join("existing.txt"), "tracked content").unwrap();

    let cfg = FactoryConfig::default();
    let holdout_dir = cfg.holdout_dir(dir.path());
    std::fs::create_dir_all(holdout_dir.join("feat-task")).unwrap();
    std::fs::write(
        holdout_dir.join("feat-task").join("expected.txt"),
        "secret-token-42",
    )
    .unwrap();

    let verifier = ShellVerifier::new(dir.path(), &cfg);

    // 1. Valid overlay copies file into a nested dir, check reads it, and Guard removes file + dir
    let check_cmd = if cfg!(windows) {
        r#"powershell -NoProfile -NonInteractive -Command "if ([IO.File]::ReadAllText((Join-Path (Get-Location) 'tests\__holdout__\expected.txt')).Trim() -ne 'secret-token-42') { exit 1 }""#.to_string()
    } else {
        "test \"$(cat tests/__holdout__/expected.txt)\" = \"secret-token-42\"".to_string()
    };

    let task = WorkSpec {
        id: Some("feat-task".to_string()),
        title: "feat: overlay test".to_string(),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: vec![],
        max_attempts: Some(1),
        timeout_secs: Some(30),
        require_approval: Some(false),
        holdout_checks: vec![CheckSpec {
            name: "native-overlay-check".to_string(),
            command: check_cmd,
            timeout_secs: 30,
            overlay_files: vec![HoldoutOverlay {
                source: "feat-task/expected.txt".to_string(),
                target: "tests/__holdout__/expected.txt".to_string(),
            }],
        }],
    }
    .try_into_work_item(&cfg)
    .unwrap();

    let report = verifier.verify(&workdir, &task).await.unwrap();
    assert!(report.passed, "expected overlay check to pass: {report:?}");

    // Both overlaid file AND newly created parent dirs must be cleaned up automatically
    assert!(!workdir.join("tests/__holdout__/expected.txt").exists());
    assert!(!workdir.join("tests/__holdout__").exists());
    assert!(!workdir.join("tests").exists());

    // 2. Path traversal in overlay target must fail cleanly without touching anything
    let bad_traversal = WorkSpec {
        id: Some("bad-traversal".to_string()),
        title: "feat: traversal".to_string(),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: vec![],
        max_attempts: Some(1),
        timeout_secs: Some(30),
        require_approval: Some(false),
        holdout_checks: vec![CheckSpec {
            name: "traversal".to_string(),
            command: "echo ok".to_string(),
            timeout_secs: 10,
            overlay_files: vec![HoldoutOverlay {
                source: "feat-task/expected.txt".to_string(),
                target: "../escaped.txt".to_string(),
            }],
        }],
    }
    .try_into_work_item(&cfg)
    .unwrap();
    let bad_report = verifier.verify(&workdir, &bad_traversal).await.unwrap();
    assert!(!bad_report.passed);
    assert!(
        bad_report.results[0]
            .stderr
            .contains("forbidden path traversal")
    );
    assert!(!dir.path().join("escaped.txt").exists());

    // 3. Refuses to overwrite an existing file in the worktree
    let clobber = WorkSpec {
        id: Some("bad-clobber".to_string()),
        title: "feat: clobber".to_string(),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: vec![],
        max_attempts: Some(1),
        timeout_secs: Some(30),
        require_approval: Some(false),
        holdout_checks: vec![CheckSpec {
            name: "clobber".to_string(),
            command: "echo ok".to_string(),
            timeout_secs: 10,
            overlay_files: vec![HoldoutOverlay {
                source: "feat-task/expected.txt".to_string(),
                target: "existing.txt".to_string(),
            }],
        }],
    }
    .try_into_work_item(&cfg)
    .unwrap();
    let clobber_report = verifier.verify(&workdir, &clobber).await.unwrap();
    assert!(!clobber_report.passed);
    assert!(
        clobber_report.results[0]
            .stderr
            .contains("refusing to overwrite existing worktree file")
    );
    assert_eq!(
        std::fs::read_to_string(workdir.join("existing.txt")).unwrap(),
        "tracked content"
    );
}

#[tokio::test]
async fn intake_end_to_end_story_to_dag_and_holdout_overlay_execution() {
    let _guard = ENV_LOCK.lock().await;
    let xdg = TempDir::new().unwrap();
    let data_root = xdg.path().join("data");
    let cache_root = xdg.path().join("cache");
    // SAFETY: guarded by `ENV_LOCK`.
    unsafe {
        std::env::set_var("FACTORY_DATA_DIR", &data_root);
        std::env::set_var("FACTORY_CACHE_DIR", &cache_root);
    }

    let repo = init_clean_repo();
    let paths = FactoryEngine::init_repo_with_mode(repo.path(), StorageMode::Private, false)
        .await
        .unwrap();

    // Configure a scripted worker handling:
    // - FACTORY_INTAKE_STAGE=triage -> returns 1 clarifying question JSON
    // - FACTORY_INTAKE_STAGE=synthesize -> returns a 2-task DAG with a native holdout overlay
    // - normal execution -> writes the expected artifacts for each task
    let holdout_check_cmd = if cfg!(windows) {
        r#"powershell -NoProfile -NonInteractive -Command "$e = [IO.File]::ReadAllText((Join-Path (Get-Location) 'tests\__holdout__\expected.txt')).Trim(); $a = [IO.File]::ReadAllText((Join-Path (Get-Location) 'greeting.txt')).Trim(); if ($a -ne $e) { exit 1 }""#
    } else {
        r#"test "$(cat greeting.txt)" = "$(cat tests/__holdout__/expected.txt)""#
    };

    let triage_json = r#"{"summary":"Add a configurable greeting feature","questions":[{"question":"What greeting phrase should be used?","default_answer":"Hello Trellis","reason":"Determines expected output in tests"}]}"#;
    let synthesize_json = serde_json::json!({
        "summary": "Implement greeting core and expose summary file",
        "tasks": [
            {
                "id": "greeting-core",
                "title": "feat: add greeting artifact",
                "description": "Write greeting.txt containing Hello Trellis.",
                "acceptance_criteria": ["greeting.txt contains Hello Trellis"],
                "depends_on": [],
                "holdout_files": [
                    {
                        "filename": "expected.txt",
                        "mount_to": "tests/__holdout__/expected.txt",
                        "content": "Hello Trellis\n"
                    }
                ],
                "holdout_checks": [
                    {
                        "name": "greeting-overlay-check",
                        "command": holdout_check_cmd,
                        "timeout_secs": 30
                    }
                ]
            },
            {
                "id": "greeting-docs",
                "title": "docs: document greeting feature",
                "description": "Create GREETING.md after greeting-core lands.",
                "acceptance_criteria": ["GREETING.md exists"],
                "depends_on": ["greeting-core"],
                "holdout_files": [],
                "holdout_checks": []
            }
        ]
    })
    .to_string();

    let scripts_dir = xdg.path().join("scripts");
    std::fs::create_dir_all(&scripts_dir).unwrap();
    std::fs::write(scripts_dir.join("triage.json"), triage_json).unwrap();
    std::fs::write(scripts_dir.join("synthesize.json"), &synthesize_json).unwrap();

    let worker_profile = if cfg!(windows) {
        let ps = format!(
            r##"
$ErrorActionPreference = 'Stop'
if ($env:FACTORY_INTAKE_STAGE -eq 'triage') {{
  [Console]::Out.Write([IO.File]::ReadAllText('{}'))
  exit 0
}}
if ($env:FACTORY_INTAKE_STAGE -eq 'synthesize') {{
  $p = [IO.File]::ReadAllText($env:FACTORY_PROMPT_FILE)
  if (-not $p.Contains('Hello Trellis')) {{ exit 4 }}
  [Console]::Out.Write([IO.File]::ReadAllText('{}'))
  exit 0
}}
if ($env:FACTORY_TASK_ID -eq 'greeting-core') {{
  [IO.File]::WriteAllText((Join-Path (Get-Location) 'greeting.txt'), "Hello Trellis`n")
}} elseif ($env:FACTORY_TASK_ID -eq 'greeting-docs') {{
  [IO.File]::WriteAllText((Join-Path (Get-Location) 'GREETING.md'), "# Greeting`n")
}}
"##,
            scripts_dir.join("triage.json").display(),
            scripts_dir.join("synthesize.json").display(),
        );
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("powershell".to_string()),
            args: vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                ps,
            ],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    } else {
        let sh = format!(
            r##"
set -e
if [ "${{FACTORY_INTAKE_STAGE:-}}" = "triage" ]; then
  cat '{}'
  exit 0
fi
if [ "${{FACTORY_INTAKE_STAGE:-}}" = "synthesize" ]; then
  grep -q "Hello Trellis" "$FACTORY_PROMPT_FILE"
  cat '{}'
  exit 0
fi
if [ "$FACTORY_TASK_ID" = "greeting-core" ]; then
  echo "Hello Trellis" > greeting.txt
elif [ "$FACTORY_TASK_ID" = "greeting-docs" ]; then
  echo "# Greeting" > GREETING.md
fi
"##,
            scripts_dir.join("triage.json").display(),
            scripts_dir.join("synthesize.json").display(),
        );
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("sh".to_string()),
            args: vec!["-c".to_string(), sh],
            env: HashMap::new(),
            timeout_secs: Some(30),
        }
    };

    let mut cfg = FactoryConfig::load_for_paths(&paths).unwrap();
    cfg.integration.mode = factory_core::IntegrationMode::LocalMerge;
    cfg.policy.require_approval = false;
    cfg.worker.default = "scripted".to_string();
    cfg.worker
        .profiles
        .insert("scripted".to_string(), worker_profile);
    cfg.save_to_path(&paths.config_path).unwrap();

    let engine = FactoryEngine::open(repo.path().to_path_buf()).unwrap();
    let story = "As a user, I want the app to output a greeting and document it.";

    // 1. Triage returns clarifying question
    let triage = analyze_story(&engine, story, None).await.unwrap();
    assert_eq!(triage.questions.len(), 1);
    assert_eq!(
        triage.questions[0].default_answer.as_deref(),
        Some("Hello Trellis")
    );

    // 2. Synthesize produces validated 2-task DAG with native holdout overlay
    let answers = vec![QaAnswer {
        question: triage.questions[0].question.clone(),
        answer: "Hello Trellis".to_string(),
    }];
    let plan = synthesize_plan(&engine, story, &answers, None, None)
        .await
        .unwrap();
    assert_eq!(plan.tasks.len(), 2);

    // 3. Commit materializes holdouts + private specs and enqueues DAG
    let committed = commit_intake_plan(&engine, &plan, None, true).unwrap();
    assert_eq!(committed.items.len(), 2);
    assert_eq!(committed.holdout_files.len(), 1);
    assert!(committed.holdout_files[0].starts_with(&data_root));
    assert_eq!(committed.spec_files.len(), 2);

    // 4. Execute the entire DAG end-to-end!
    let results = engine.drain_queue(2).await.unwrap();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|t| t.status == TaskStatus::Done));

    // Merged artifacts exist on main; holdout overlay directory was NEVER committed or left behind
    assert_eq!(
        std::fs::read_to_string(repo.path().join("greeting.txt"))
            .unwrap()
            .trim(),
        "Hello Trellis"
    );
    assert!(repo.path().join("GREETING.md").exists());
    assert!(!repo.path().join("tests").exists());
    assert!(!repo.path().join("factory.toml").exists());
    assert!(!repo.path().join(".factory").exists());

    // SAFETY: guarded by `ENV_LOCK`.
    unsafe {
        std::env::remove_var("FACTORY_DATA_DIR");
        std::env::remove_var("FACTORY_CACHE_DIR");
    }
}
