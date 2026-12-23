use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use factory_core::{
    CheckSpec, DoctorReport, DoctorStatus, FactoryConfig, SqliteStore, WorkerKind, WorkerProfile,
};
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

fn init_temp_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "CLI Test"]);
    git(dir.path(), &["config", "user.email", "cli@factory.local"]);
    std::fs::write(dir.path().join("README.md"), "# CLI Test\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), "/.factory\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-m", "initial commit"]);
    dir
}

fn write_healthy_config(repo: &Path) -> FactoryConfig {
    let mut cfg = FactoryConfig::default();
    cfg.factory.base_branch = "main".to_string();
    cfg.worker.default = "shell-worker".to_string();
    let (shell_cmd, shell_args, check_cmd) = if cfg!(windows) {
        (
            "cmd",
            vec!["/C".to_string(), "exit /b 0".to_string()],
            "exit /b 0",
        )
    } else {
        ("sh", vec!["-c".to_string(), "true".to_string()], "true")
    };
    cfg.worker.profiles.insert(
        "shell-worker".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some(shell_cmd.to_string()),
            args: shell_args,
            env: HashMap::new(),
            timeout_secs: Some(30),
        },
    );
    cfg.verification.checks.push(CheckSpec {
        name: "smoke".to_string(),
        command: check_cmd.to_string(),
        timeout_secs: 10,
    });
    cfg.save_to_repo(repo).unwrap();
    let _ = SqliteStore::open(&cfg.db_path(repo)).unwrap();
    cfg
}

#[test]
fn cli_doctor_human_and_json_pass_on_healthy_repo() {
    let repo = init_temp_repo();
    write_healthy_config(repo.path());

    // Human-readable output
    let out = Command::new(factory_bin())
        .args(["--repo", repo.path().to_str().unwrap(), "doctor"])
        .output()
        .expect("factory doctor should run");
    assert!(
        out.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[PASS]"));
    assert!(stdout.contains("git_repository"));
    assert!(stdout.contains("configuration"));
    assert!(stdout.contains("base_branch"));
    assert!(stdout.contains("state_store"));
    assert!(stdout.contains("default_worker"));
    assert!(stdout.contains("verification_checks"));

    // JSON output
    let json_out = Command::new(factory_bin())
        .args(["--repo", repo.path().to_str().unwrap(), "doctor", "--json"])
        .output()
        .expect("factory doctor --json should run");
    assert!(json_out.status.success());
    let report: DoctorReport =
        serde_json::from_slice(&json_out.stdout).expect("valid DoctorReport JSON");
    assert!(report.passed);
    assert_eq!(report.fail_count(), 0);
}

#[test]
fn cli_doctor_exits_nonzero_and_prints_json_when_checks_fail() {
    let repo = init_temp_repo();
    let mut cfg = write_healthy_config(repo.path());
    cfg.factory.base_branch = "missing-branch".to_string();
    cfg.worker.profiles.insert(
        "shell-worker".to_string(),
        WorkerProfile {
            kind: WorkerKind::Shell,
            command: Some("nonexistent-worker-bin-xyz".to_string()),
            args: vec![],
            env: HashMap::new(),
            timeout_secs: None,
        },
    );
    cfg.save_to_repo(repo.path()).unwrap();

    // JSON mode must still print valid JSON before exiting non-zero
    let json_out = Command::new(factory_bin())
        .args(["--repo", repo.path().to_str().unwrap(), "doctor", "--json"])
        .output()
        .expect("factory doctor --json should run");
    assert!(!json_out.status.success());
    let report: DoctorReport =
        serde_json::from_slice(&json_out.stdout).expect("valid DoctorReport JSON on failure");
    assert!(!report.passed);
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.name == "base_branch" && c.status == DoctorStatus::Fail)
    );
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.name == "default_worker" && c.status == DoctorStatus::Fail)
    );

    // Human mode must print FAIL report before exiting non-zero
    let human_out = Command::new(factory_bin())
        .args(["--repo", repo.path().to_str().unwrap(), "doctor"])
        .output()
        .expect("factory doctor should run");
    assert!(!human_out.status.success());
    let stdout = String::from_utf8_lossy(&human_out.stdout);
    assert!(stdout.contains("[FAIL]"));
    assert!(stdout.contains("base_branch"));
    assert!(stdout.contains("default_worker"));
}

#[test]
fn cli_doctor_reports_structured_failure_outside_git_repo() {
    let dir = TempDir::new().unwrap();

    let out = Command::new(factory_bin())
        .args(["--repo", dir.path().to_str().unwrap(), "doctor", "--json"])
        .output()
        .expect("factory doctor --json should run outside git repo");
    assert!(!out.status.success());
    let report: DoctorReport =
        serde_json::from_slice(&out.stdout).expect("valid DoctorReport JSON outside git repo");
    assert!(!report.passed);
    assert!(
        report
            .checks
            .iter()
            .any(|c| c.name == "git_repository" && c.status == DoctorStatus::Fail)
    );
}
