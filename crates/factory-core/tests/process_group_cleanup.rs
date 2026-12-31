#![cfg(unix)]

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use factory_core::{
    CheckSpec, CliWorker, FactoryConfig, FactoryError, ShellVerifier, Verifier, WorkItem, WorkSpec,
    Worker, WorkerKind, WorkerProfile, WorkerRequest,
};
use tempfile::TempDir;

fn dummy_task(id: &str) -> WorkItem {
    let cfg = FactoryConfig::default();
    WorkSpec {
        id: Some(id.to_string()),
        title: format!("Task {id}"),
        description: "Test task for process-group cleanup".to_string(),
        acceptance_criteria: vec![],
        base_branch: None,
        worker: None,
        depends_on: vec![],
        max_attempts: Some(1),
        timeout_secs: Some(1),
        require_approval: Some(false),
        holdout_checks: vec![],
    }
    .into_work_item(&cfg)
}

fn read_pid(path: &Path) -> u32 {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("failed to read PID file {}: {e}", path.display()))
        .trim()
        .parse()
        .expect("PID file should contain a valid integer PID")
}

fn is_pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn assert_pid_terminated(pid: u32, label: &str) {
    let alive = is_pid_alive(pid);
    if alive {
        // Best-effort cleanup so a failing test never leaks background sleep processes
        let _ = Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    assert!(
        !alive,
        "{label} (PID {pid}) should not be alive after timeout"
    );
}

#[tokio::test]
async fn worker_timeout_terminates_grandchild_process_group() {
    let dir = TempDir::new().unwrap();
    let workdir = dir.path().join("worktree");
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&workdir).unwrap();

    let profile = WorkerProfile {
        kind: WorkerKind::Shell,
        command: Some("sh".to_string()),
        args: vec![
            "-c".to_string(),
            "sleep 60 & echo $! > grandchild.pid; wait".to_string(),
        ],
        env: HashMap::new(),
        timeout_secs: Some(1),
    };

    let worker = CliWorker::new("timeout-shell".to_string(), profile);
    let log_file = logs.join("attempt-1.log");
    let req = WorkerRequest {
        task: dummy_task("worker-pg-cleanup"),
        attempt_num: 1,
        workdir: workdir.clone(),
        prompt: "test prompt".to_string(),
        prompt_file: logs.join("attempt-1.prompt.md"),
        log_file: log_file.clone(),
        timeout: Duration::from_secs(1),
    };

    let err = worker
        .execute(&req)
        .await
        .expect_err("worker should time out");
    assert!(
        matches!(err, FactoryError::Timeout(1)),
        "expected FactoryError::Timeout(1), got {err:?}"
    );

    let log_contents = std::fs::read_to_string(&log_file).expect("timeout log should be written");
    assert!(log_contents.contains("timed out after 1s"));

    let grandchild_pid = read_pid(&workdir.join("grandchild.pid"));
    assert_pid_terminated(grandchild_pid, "worker grandchild process");
}

#[tokio::test]
async fn verifier_timeout_terminates_grandchild_process_group() {
    let dir = TempDir::new().unwrap();
    let workdir = dir.path().join("worktree");
    std::fs::create_dir_all(&workdir).unwrap();

    let mut cfg = FactoryConfig::default();
    cfg.verification.checks.push(CheckSpec {
        name: "hanging-check".to_string(),
        command: "sleep 60 & echo $! > check_grandchild.pid; wait".to_string(),
        timeout_secs: 1,
        overlay_files: vec![],
    });

    let verifier = ShellVerifier::new(dir.path(), &cfg);
    let task = dummy_task("verifier-pg-cleanup");

    let report = verifier
        .verify(&workdir, &task)
        .await
        .expect("verifier should return report on timeout");

    assert!(!report.passed);
    assert_eq!(report.results.len(), 1);
    assert!(!report.results[0].passed);
    assert!(
        report.results[0].stderr.contains("timed out after 1s"),
        "unexpected stderr: {}",
        report.results[0].stderr
    );

    let grandchild_pid = read_pid(&workdir.join("check_grandchild.pid"));
    assert_pid_terminated(grandchild_pid, "verifier check grandchild process");
}

#[tokio::test]
async fn verifier_timeout_escalates_to_sigkill_for_sigterm_ignoring_grandchild() {
    let dir = TempDir::new().unwrap();
    let workdir = dir.path().join("worktree");
    std::fs::create_dir_all(&workdir).unwrap();

    let mut cfg = FactoryConfig::default();
    cfg.verification.checks.push(CheckSpec {
        name: "stubborn-check".to_string(),
        command: "trap '' TERM; (trap '' TERM; exec sleep 60) & echo $! > stubborn.pid; wait"
            .to_string(),
        timeout_secs: 1,
        overlay_files: vec![],
    });

    let verifier = ShellVerifier::new(dir.path(), &cfg);
    let task = dummy_task("verifier-sigkill-cleanup");

    let report = verifier
        .verify(&workdir, &task)
        .await
        .expect("verifier should return report on timeout");

    assert!(!report.passed);
    assert_eq!(report.results.len(), 1);
    assert!(report.results[0].stderr.contains("timed out after 1s"));

    let grandchild_pid = read_pid(&workdir.join("stubborn.pid"));
    assert_pid_terminated(grandchild_pid, "SIGTERM-ignoring verifier grandchild");
}
