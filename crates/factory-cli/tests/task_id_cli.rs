use std::path::Path;
use std::process::Command;

use factory_core::{FactoryConfig, SqliteStore};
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

fn init_temp_repo() -> (TempDir, FactoryConfig) {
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
    cfg.save_to_repo(dir.path()).unwrap();
    let _ = SqliteStore::open(&cfg.db_path(dir.path())).unwrap();
    (dir, cfg)
}

#[test]
fn cli_add_rejects_invalid_task_ids_without_mutating_sqlite() {
    let (repo, cfg) = init_temp_repo();

    let invalid_ids = [
        "../escape",
        "_engine",
        "foo/bar",
        "UpperCase",
        "has space",
        "-leading",
        "",
    ];

    for bad_id in invalid_ids {
        let out = Command::new(factory_bin())
            .args([
                "--repo",
                repo.path().to_str().unwrap(),
                "add",
                &format!("--id={bad_id}"),
                "--title",
                "Invalid task",
            ])
            .output()
            .expect("factory add should execute");

        assert!(
            !out.status.success(),
            "expected non-zero exit for invalid id `{bad_id}`, stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("Invalid task ID"),
            "expected clear error message for `{bad_id}`, got stderr: {stderr}"
        );
    }

    let store = SqliteStore::open(&cfg.db_path(repo.path())).unwrap();
    assert!(
        store.list_tasks().unwrap().is_empty(),
        "SQLite tasks table must remain empty after rejected CLI adds"
    );
}

#[test]
fn cli_add_accepts_valid_task_id_and_persists_to_sqlite() {
    let (repo, cfg) = init_temp_repo();

    let out = Command::new(factory_bin())
        .args([
            "--repo",
            repo.path().to_str().unwrap(),
            "add",
            "--id",
            "task_1-2",
            "--title",
            "Valid task",
        ])
        .output()
        .expect("factory add should execute");

    assert!(
        out.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let store = SqliteStore::open(&cfg.db_path(repo.path())).unwrap();
    let tasks = store.list_tasks().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, "task_1-2");
}
