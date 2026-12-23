use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
#[cfg(unix)]
use std::process::Stdio;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use factory_core::TaskStatus;
use factory_core::{CheckSpec, CleanReport, FactoryConfig, SqliteStore, WorkerKind, WorkerProfile};
use tempfile::TempDir;

fn factory_bin() -> &'static str {
    env!("CARGO_BIN_EXE_factory")
}

fn git(dir: &Path, args: &[&str]) {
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

fn init_temp_repo(cleanup_worktree: bool) -> (TempDir, FactoryConfig) {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "CLI Test"]);
    git(dir.path(), &["config", "user.email", "cli@factory.local"]);
    std::fs::write(dir.path().join("README.md"), "# CLI Test\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), "/.factory\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "initial commit"]);

    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.policy.require_approval = false;
    cfg.integration.cleanup_worktree = cleanup_worktree;
    cfg.worker.default = "scripted".to_string();
    let (worker_cmd, worker_args, check_cmd) = if cfg!(windows) {
        (
            "powershell",
            vec![
                "-NoProfile".to_string(),
                "-NonInteractive".to_string(),
                "-Command".to_string(),
                r#"if ($env:FACTORY_TASK_ID -eq 'fail-task') { [Console]::Error.WriteLine('intentional error'); exit 1 } [IO.File]::WriteAllText((Join-Path (Get-Location) "$($env:FACTORY_TASK_ID).txt"), "ok:$($env:FACTORY_TASK_ID)`n")"#
                    .to_string(),
            ],
            "exit /b 0",
        )
    } else {
        (
            "sh",
            vec![
                "-c".to_string(),
                r#"
if [ "$FACTORY_TASK_ID" = "fail-task" ]; then
  echo "intentional error" >&2
  exit 1
fi
echo "ok:$FACTORY_TASK_ID" > "$FACTORY_TASK_ID.txt"
"#
                .to_string(),
            ],
            "true",
        )
    };
    cfg.worker.profiles.insert(
        "scripted".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some(worker_cmd.to_string()),
            args: worker_args,
            env: HashMap::new(),
            timeout_secs: Some(30),
        },
    );
    cfg.verification.checks.push(CheckSpec {
        name: "smoke".to_string(),
        command: check_cmd.to_string(),
        timeout_secs: 10,
    });
    cfg.save_to_repo(dir.path()).unwrap();
    let _ = SqliteStore::open(&cfg.db_path(dir.path())).unwrap();
    (dir, cfg)
}

fn run_factory(repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new(factory_bin())
        .arg("--repo")
        .arg(repo)
        .args(args)
        .output()
        .expect("factory binary should execute")
}

#[test]
fn cli_run_streams_live_events_to_stderr_and_quiet_suppresses_them() {
    let (repo, _cfg) = init_temp_repo(true);

    let add_out = run_factory(
        repo.path(),
        &[
            "add",
            "--id",
            "stream-demo",
            "--title",
            "Stream demo",
            "--auto-approve",
        ],
    );
    assert!(
        add_out.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&add_out.stderr)
    );

    // 1. Default `factory run <id>` streams live timestamped progress lines to stderr
    let run_out = run_factory(repo.path(), &["run", "stream-demo"]);
    assert!(
        run_out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&run_out.stderr)
    );
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    for expected in [
        "[stream-demo] sandbox.ready:",
        "[stream-demo] worker.started:",
        "[stream-demo] worker.completed:",
        "[stream-demo] verification.passed:",
        "[stream-demo] task.done:",
    ] {
        assert!(
            stderr.contains(expected),
            "expected stderr to contain `{expected}`, got:\n{stderr}"
        );
    }
    // Check timestamp prefix format `[HH:MM:SS] [stream-demo]`
    let first_line = stderr.lines().next().expect("stderr should have lines");
    assert!(
        first_line.starts_with('[') && first_line.len() >= 10 && &first_line[9..10] == "]",
        "expected `[HH:MM:SS]` timestamp prefix, got: {first_line}"
    );

    // 2. `factory run <id> --quiet` suppresses progress lines on stderr
    let add_q1 = run_factory(
        repo.path(),
        &[
            "add",
            "--id",
            "quiet-single",
            "--title",
            "Quiet single",
            "--auto-approve",
        ],
    );
    assert!(add_q1.status.success());

    let quiet_out = run_factory(repo.path(), &["run", "quiet-single", "--quiet"]);
    assert!(
        quiet_out.status.success(),
        "run --quiet failed: {}",
        String::from_utf8_lossy(&quiet_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&quiet_out.stderr).trim().is_empty(),
        "expected empty stderr with --quiet, got:\n{}",
        String::from_utf8_lossy(&quiet_out.stderr)
    );

    // 3. `factory run -q` (drain mode with short flag) also suppresses progress lines
    let add_q2 = run_factory(
        repo.path(),
        &[
            "add",
            "--id",
            "quiet-drain",
            "--title",
            "Quiet drain",
            "--auto-approve",
        ],
    );
    assert!(add_q2.status.success());

    let drain_quiet_out = run_factory(repo.path(), &["run", "-q"]);
    assert!(
        drain_quiet_out.status.success(),
        "run -q failed: {}",
        String::from_utf8_lossy(&drain_quiet_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&drain_quiet_out.stderr)
            .trim()
            .is_empty(),
        "expected empty stderr with -q, got:\n{}",
        String::from_utf8_lossy(&drain_quiet_out.stderr)
    );
}

#[cfg(unix)]
#[test]
fn cli_watch_streams_live_events_and_quiet_suppresses_them() {
    let (repo, cfg) = init_temp_repo(true);
    let store = SqliteStore::open(&cfg.db_path(repo.path())).unwrap();

    // Helper to spawn watch, wait for task to reach Done, send SIGINT, return stderr
    let run_watch_for_task = |task_id: &str, quiet: bool| -> String {
        let add = run_factory(
            repo.path(),
            &["add", "--id", task_id, "--title", task_id, "--auto-approve"],
        );
        assert!(add.status.success());

        let mut cmd = Command::new(factory_bin());
        cmd.arg("--repo")
            .arg(repo.path())
            .args(["watch", "--poll-ms", "40"]);
        if quiet {
            cmd.arg("--quiet");
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

        let child = cmd.spawn().expect("factory watch should spawn");
        let pid = child.id();

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(task) = store.get_task(task_id)
                && task.status == TaskStatus::Done
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }

        // Request graceful shutdown via SIGINT
        let _ = Command::new("kill")
            .args(["-INT", &pid.to_string()])
            .status();

        let output = child
            .wait_with_output()
            .expect("factory watch should exit after SIGINT");
        assert!(
            output.status.success(),
            "watch exited non-zero: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(store.get_task(task_id).unwrap().status, TaskStatus::Done);
        String::from_utf8_lossy(&output.stderr).to_string()
    };

    let loud_stderr = run_watch_for_task("watch-loud", false);
    assert!(
        loud_stderr.contains("[watch-loud] worker.started:"),
        "expected watch stderr to stream worker.started, got:\n{loud_stderr}"
    );
    assert!(
        loud_stderr.contains("[watch-loud] task.done:"),
        "expected watch stderr to stream task.done, got:\n{loud_stderr}"
    );

    let quiet_stderr = run_watch_for_task("watch-quiet", true);
    assert!(
        quiet_stderr.trim().is_empty(),
        "expected empty stderr with watch --quiet, got:\n{quiet_stderr}"
    );
}

#[test]
fn cli_clean_dry_run_real_cleanup_all_logs_and_json() {
    let (repo, mut cfg) = init_temp_repo(false);
    // Use policy.require_approval = true by default so tasks without --auto-approve pause at gate
    cfg.policy.require_approval = true;
    cfg.save_to_repo(repo.path()).unwrap();

    // 1. Done task (cleanup_worktree=false leaves its git worktree on disk)
    assert!(
        run_factory(
            repo.path(),
            &[
                "add",
                "--id",
                "done-task",
                "--title",
                "Done task",
                "--auto-approve",
            ]
        )
        .status
        .success()
    );
    assert!(
        run_factory(repo.path(), &["run", "done-task", "-q"])
            .status
            .success()
    );

    // 2. AwaitingApproval task (active -> must NOT be removed)
    assert!(
        run_factory(
            repo.path(),
            &["add", "--id", "awaiting-task", "--title", "Awaiting task"]
        )
        .status
        .success()
    );
    assert!(
        run_factory(repo.path(), &["run", "awaiting-task", "-q"])
            .status
            .success()
    );

    // 3. Failed task (preserved for inspection/retry)
    assert!(
        run_factory(
            repo.path(),
            &[
                "add",
                "--id",
                "fail-task",
                "--title",
                "Fail task",
                "--max-attempts",
                "1",
                "--auto-approve",
            ]
        )
        .status
        .success()
    );
    assert!(
        run_factory(repo.path(), &["run", "fail-task", "-q"])
            .status
            .success()
    );

    // 4. Orphaned worktree + orphaned log dir
    let canon_repo = factory_core::discover_repo_root(repo.path()).unwrap();
    let wt_dir = cfg.worktrees_dir(&canon_repo);
    let logs_dir = cfg.logs_dir(&canon_repo);
    let orphan_wt = wt_dir.join("orphan-dir");
    std::fs::create_dir_all(&orphan_wt).unwrap();
    let orphan_log = logs_dir.join("orphan-dir");
    std::fs::create_dir_all(&orphan_log).unwrap();
    std::fs::write(orphan_log.join("attempt-1.log"), "orphan").unwrap();

    // --- Dry run (JSON) ---
    let dry_json_out = run_factory(repo.path(), &["clean", "--dry-run", "--json"]);
    assert!(
        dry_json_out.status.success(),
        "clean --dry-run --json failed: {}",
        String::from_utf8_lossy(&dry_json_out.stderr)
    );
    let dry_report: CleanReport =
        serde_json::from_slice(&dry_json_out.stdout).expect("valid CleanReport JSON");
    assert!(dry_report.dry_run);
    assert_eq!(dry_report.removed_worktrees.len(), 2);
    assert!(
        dry_report
            .removed_worktrees
            .contains(&wt_dir.join("done-task"))
    );
    assert!(dry_report.removed_worktrees.contains(&orphan_wt));
    assert!(dry_report.removed_logs.is_empty());
    assert_eq!(
        dry_report.skipped_active,
        vec!["awaiting-task", "fail-task"]
    );
    // Dry run did not delete anything
    assert!(wt_dir.join("done-task").exists());
    assert!(orphan_wt.exists());
    assert!(wt_dir.join("awaiting-task").exists());
    assert!(wt_dir.join("fail-task").exists());

    // --- Dry run (Human) ---
    let dry_human_out = run_factory(repo.path(), &["clean", "--dry-run"]);
    assert!(dry_human_out.status.success());
    let dry_human_stdout = String::from_utf8_lossy(&dry_human_out.stdout);
    assert!(dry_human_stdout.contains("dry run"));
    assert!(dry_human_stdout.contains("done-task"));
    assert!(dry_human_stdout.contains("orphan-dir"));
    assert!(dry_human_stdout.contains("awaiting-task"));

    // --- Real clean (JSON, worktrees only) ---
    let real_out = run_factory(repo.path(), &["clean", "--json"]);
    assert!(
        real_out.status.success(),
        "clean --json failed: {}",
        String::from_utf8_lossy(&real_out.stderr)
    );
    let real_report: CleanReport =
        serde_json::from_slice(&real_out.stdout).expect("valid CleanReport JSON");
    assert!(!real_report.dry_run);
    assert_eq!(real_report.removed_worktrees.len(), 2);
    assert!(real_report.removed_logs.is_empty());
    assert_eq!(
        real_report.skipped_active,
        vec!["awaiting-task", "fail-task"]
    );
    // Done and orphan worktrees deleted; active/failed preserved; logs still intact
    assert!(!wt_dir.join("done-task").exists());
    assert!(!orphan_wt.exists());
    assert!(wt_dir.join("awaiting-task").exists());
    assert!(wt_dir.join("fail-task").exists());
    assert!(logs_dir.join("done-task").exists());
    assert!(orphan_log.exists());

    // --- Real clean with --all-logs (JSON) ---
    let logs_out = run_factory(repo.path(), &["clean", "--all-logs", "--json"]);
    assert!(
        logs_out.status.success(),
        "clean --all-logs --json failed: {}",
        String::from_utf8_lossy(&logs_out.stderr)
    );
    let logs_report: CleanReport =
        serde_json::from_slice(&logs_out.stdout).expect("valid CleanReport JSON");
    assert!(!logs_report.dry_run);
    assert!(logs_report.removed_worktrees.is_empty());
    assert_eq!(logs_report.removed_logs.len(), 2);
    assert!(
        logs_report
            .removed_logs
            .contains(&logs_dir.join("done-task"))
    );
    assert!(logs_report.removed_logs.contains(&orphan_log));
    assert_eq!(
        logs_report.skipped_active,
        vec!["awaiting-task", "fail-task"]
    );
    // Terminal/orphan logs deleted; active/failed logs preserved
    assert!(!logs_dir.join("done-task").exists());
    assert!(!orphan_log.exists());
    assert!(logs_dir.join("awaiting-task").exists());
    assert!(logs_dir.join("fail-task").exists());
}
