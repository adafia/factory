use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::FactoryConfig;
use crate::git;
use crate::paths::{StorageMode, resolve_repo_paths};
use crate::store::SqliteStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctorStatus {
    Pass,
    Warn,
    Fail,
}

impl DoctorStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

impl fmt::Display for DoctorStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: DoctorStatus,
    pub details: String,
}

impl DoctorCheck {
    pub fn pass(name: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: DoctorStatus::Pass,
            details: details.into(),
        }
    }

    pub fn warn(name: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: DoctorStatus::Warn,
            details: details.into(),
        }
    }

    pub fn fail(name: impl Into<String>, details: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            status: DoctorStatus::Fail,
            details: details.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub repo_root: PathBuf,
    pub passed: bool,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    pub fn from_checks(repo_root: PathBuf, checks: Vec<DoctorCheck>) -> Self {
        let passed = checks.iter().all(|c| c.status != DoctorStatus::Fail);
        Self {
            repo_root,
            passed,
            checks,
        }
    }

    pub fn pass_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == DoctorStatus::Pass)
            .count()
    }

    pub fn warn_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == DoctorStatus::Warn)
            .count()
    }

    pub fn fail_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == DoctorStatus::Fail)
            .count()
    }
}

/// Runs preflight diagnostics against a repository and local environment.
/// Works cleanly even when `factory.toml` is missing/broken or the path is not a git repo.
pub async fn run_doctor(repo_root: &Path) -> DoctorReport {
    let mut checks = Vec::with_capacity(6);

    // 1. Git repository & working tree
    let (git_ok, git_check) = check_git_repository(repo_root).await;
    checks.push(git_check);

    // 2. Configuration (factory.toml)
    let (cfg, cfg_check) = check_configuration(repo_root);
    checks.push(cfg_check);

    // 3. Base branch existence
    let base_branch_check = check_base_branch(repo_root, git_ok, cfg.as_ref()).await;
    checks.push(base_branch_check);

    // 4. SQLite state store accessibility
    let store_check = check_state_store(repo_root, cfg.as_ref());
    checks.push(store_check);

    // 5. Default worker binary availability
    let worker_check = check_default_worker(repo_root, cfg.as_ref());
    checks.push(worker_check);

    // 6. Verification checks configuration
    let verification_check = check_verification_checks(cfg.as_ref());
    checks.push(verification_check);

    DoctorReport::from_checks(repo_root.to_path_buf(), checks)
}

async fn check_git_repository(repo_root: &Path) -> (bool, DoctorCheck) {
    let name = "git_repository";
    if !repo_root.exists() {
        return (
            false,
            DoctorCheck::fail(
                name,
                format!("path does not exist: {}", repo_root.display()),
            ),
        );
    }

    match git::run_git(repo_root, &["rev-parse", "--is-inside-work-tree"]).await {
        Ok(out) if out.stdout.trim() == "true" => {
            let branch_info = git::current_branch(repo_root)
                .await
                .ok()
                .filter(|b| !b.is_empty())
                .map(|b| format!("on branch `{b}`"))
                .unwrap_or_else(|| "with no commits yet".to_string());

            match git::has_tracked_dirty_changes(repo_root).await {
                Ok(false) => (
                    true,
                    DoctorCheck::pass(
                        name,
                        format!("valid git repository {branch_info}; tracked files are clean"),
                    ),
                ),
                Ok(true) => (
                    true,
                    DoctorCheck::warn(
                        name,
                        format!(
                            "valid git repository {branch_info}; tracked files have uncommitted changes (commit or stash before local merge)"
                        ),
                    ),
                ),
                Err(e) => (
                    true,
                    DoctorCheck::fail(
                        name,
                        format!("failed to inspect git working tree status: {e}"),
                    ),
                ),
            }
        }
        Ok(_) => (
            false,
            DoctorCheck::fail(
                name,
                format!("{} is not inside a git working tree", repo_root.display()),
            ),
        ),
        Err(e) => (
            false,
            DoctorCheck::fail(
                name,
                format!(
                    "{} is not a valid git repository ({e})",
                    repo_root.display()
                ),
            ),
        ),
    }
}

fn check_configuration(repo_root: &Path) -> (Option<FactoryConfig>, DoctorCheck) {
    let name = "configuration";
    let paths = match resolve_repo_paths(repo_root) {
        Ok(p) => p,
        Err(e) => return (None, DoctorCheck::fail(name, e.to_string())),
    };
    match FactoryConfig::load_for_paths(&paths) {
        Ok(cfg) => {
            if cfg.factory.base_branch.trim().is_empty() {
                return (
                    Some(cfg),
                    DoctorCheck::fail(name, "`factory.base_branch` must not be empty"),
                );
            }
            if cfg.factory.concurrency == 0 {
                return (
                    Some(cfg),
                    DoctorCheck::fail(name, "`factory.concurrency` must be at least 1"),
                );
            }
            if cfg.factory.default_max_attempts == 0 {
                return (
                    Some(cfg),
                    DoctorCheck::fail(name, "`factory.default_max_attempts` must be at least 1"),
                );
            }
            let overlay_note =
                if paths.mode == StorageMode::Shared && paths.local_override_path.exists() {
                    format!(" + overlay {}", paths.local_override_path.display())
                } else {
                    String::new()
                };
            let details = format!(
                "loaded {} [{} mode]{overlay_note} (base_branch=`{}`, default_worker=`{}`)",
                paths.config_path.display(),
                paths.mode.as_str(),
                cfg.factory.base_branch,
                cfg.worker.default
            );
            (Some(cfg), DoctorCheck::pass(name, details))
        }
        Err(e) => (None, DoctorCheck::fail(name, e.to_string())),
    }
}

async fn check_base_branch(
    repo_root: &Path,
    git_ok: bool,
    cfg: Option<&FactoryConfig>,
) -> DoctorCheck {
    let name = "base_branch";
    if !git_ok {
        return DoctorCheck::fail(
            name,
            "cannot verify base branch because repository is not a valid git repository",
        );
    }

    let Some(cfg) = cfg else {
        return DoctorCheck::fail(
            name,
            "cannot verify base branch because factory.toml could not be loaded",
        );
    };

    let branch = cfg.factory.base_branch.trim();
    if branch.is_empty() {
        return DoctorCheck::fail(name, "`factory.base_branch` is empty in factory.toml");
    }

    match git::branch_exists(repo_root, branch).await {
        Ok(true) => DoctorCheck::pass(name, format!("branch `{branch}` exists")),
        Ok(false) => DoctorCheck::fail(
            name,
            format!("base branch `{branch}` does not exist in git"),
        ),
        Err(e) => DoctorCheck::fail(
            name,
            format!("failed to verify base branch `{branch}`: {e}"),
        ),
    }
}

fn check_state_store(repo_root: &Path, cfg: Option<&FactoryConfig>) -> DoctorCheck {
    let name = "state_store";
    let db_path = match cfg {
        Some(c) => c.db_path(repo_root),
        None => FactoryConfig::default().db_path(repo_root),
    };

    if !db_path.exists() {
        return DoctorCheck::warn(
            name,
            format!(
                "state store not yet initialized at {} (will be created on first run)",
                db_path.display()
            ),
        );
    }

    match SqliteStore::open(&db_path).and_then(|store| store.list_tasks()) {
        Ok(tasks) => DoctorCheck::pass(
            name,
            format!(
                "SQLite state store accessible at {} ({} task(s))",
                db_path.display(),
                tasks.len()
            ),
        ),
        Err(e) => DoctorCheck::fail(
            name,
            format!("failed to open or query {}: {e}", db_path.display()),
        ),
    }
}

fn check_default_worker(repo_root: &Path, cfg: Option<&FactoryConfig>) -> DoctorCheck {
    let name = "default_worker";
    let Some(cfg) = cfg else {
        return DoctorCheck::fail(
            name,
            "cannot resolve default worker because factory.toml could not be loaded",
        );
    };

    let (profile_name, profile) = match cfg.resolve_worker_profile(None) {
        Ok(res) => res,
        Err(e) => {
            return DoctorCheck::fail(
                name,
                format!("failed to resolve default worker profile: {e}"),
            );
        }
    };

    let bin = profile.effective_command();
    if bin.trim().is_empty() {
        return DoctorCheck::fail(
            name,
            format!("worker profile `{profile_name}` has an empty command"),
        );
    }

    match resolve_executable(bin, repo_root) {
        Some(path) => DoctorCheck::pass(
            name,
            format!("profile `{profile_name}` -> `{bin}` ({})", path.display()),
        ),
        None => DoctorCheck::fail(
            name,
            format!(
                "profile `{profile_name}` executable `{bin}` not found on PATH or not executable"
            ),
        ),
    }
}

fn check_verification_checks(cfg: Option<&FactoryConfig>) -> DoctorCheck {
    let name = "verification_checks";
    let Some(cfg) = cfg else {
        return DoctorCheck::warn(
            name,
            "cannot inspect verification checks because factory.toml could not be loaded",
        );
    };

    let repo_checks = cfg.verification.checks.len();
    let holdout_checks = cfg.verification.holdout_checks.len();
    if repo_checks == 0 && holdout_checks == 0 {
        DoctorCheck::warn(
            name,
            "0 repo check(s) and 0 holdout check(s) configured (consider adding [[verification.checks]] in factory.toml)",
        )
    } else {
        DoctorCheck::pass(
            name,
            format!("{repo_checks} repo check(s), {holdout_checks} holdout check(s) configured"),
        )
    }
}

pub(crate) fn resolve_executable(bin: &str, repo_root: &Path) -> Option<PathBuf> {
    let bin = bin.trim();
    if bin.is_empty() {
        return None;
    }

    let bin_path = Path::new(bin);
    let has_path_sep = bin.contains(std::path::MAIN_SEPARATOR) || bin.contains('/');
    if has_path_sep || bin_path.is_absolute() {
        let candidate = if bin_path.is_absolute() {
            bin_path.to_path_buf()
        } else {
            repo_root.join(bin_path)
        };
        return is_executable_file(&candidate).then_some(candidate);
    }

    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        #[cfg(windows)]
        if let Some(pathext) = std::env::var_os("PATHEXT") {
            for ext in pathext.to_string_lossy().split(';') {
                let ext = ext.trim();
                if ext.is_empty() {
                    continue;
                }
                let with_ext = dir.join(format!("{bin}{ext}"));
                if is_executable_file(&with_ext) {
                    return Some(with_ext);
                }
            }
        }
    }

    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|meta| meta.is_file())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::process::Command;

    use tempfile::TempDir;

    use crate::config::{CheckSpec, WorkerKind, WorkerProfile};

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

    fn init_repo() -> TempDir {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.name", "Doctor Test"]);
        git(
            dir.path(),
            &["config", "user.email", "doctor@factory.local"],
        );
        std::fs::write(dir.path().join("README.md"), "# Test\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "/.factory\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-m", "init"]);
        dir
    }

    fn valid_config() -> FactoryConfig {
        let mut cfg = FactoryConfig::default();
        cfg.factory.base_branch = "main".to_string();
        cfg.worker.default = "shell-test".to_string();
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
            "shell-test".to_string(),
            WorkerProfile {
                kind: WorkerKind::Shell,
                command: Some(shell_cmd.to_string()),
                args: shell_args,
                env: HashMap::new(),
                timeout_secs: Some(30),
            },
        );
        cfg.verification.checks.push(CheckSpec {
            name: "true".to_string(),
            command: check_cmd.to_string(),
            timeout_secs: 10,
        });
        cfg
    }

    fn find_check<'a>(report: &'a DoctorReport, name: &str) -> &'a DoctorCheck {
        report
            .checks
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("missing check `{name}` in report: {report:?}"))
    }

    #[tokio::test]
    async fn doctor_passes_on_healthy_repo_with_uninitialized_and_initialized_store() {
        let repo = init_repo();
        let cfg = valid_config();
        cfg.save_to_repo(repo.path()).unwrap();

        // Before DB exists -> state_store emits Warn, overall report still passes
        let report = run_doctor(repo.path()).await;
        assert!(report.passed, "expected healthy report to pass: {report:?}");
        assert_eq!(
            find_check(&report, "git_repository").status,
            DoctorStatus::Pass
        );
        assert_eq!(
            find_check(&report, "configuration").status,
            DoctorStatus::Pass
        );
        assert_eq!(
            find_check(&report, "base_branch").status,
            DoctorStatus::Pass
        );
        assert_eq!(
            find_check(&report, "state_store").status,
            DoctorStatus::Warn
        );
        assert_eq!(
            find_check(&report, "default_worker").status,
            DoctorStatus::Pass
        );
        assert_eq!(
            find_check(&report, "verification_checks").status,
            DoctorStatus::Pass
        );
        // Doctor should not have created the state store file
        assert!(!cfg.db_path(repo.path()).exists());

        // Initialize store -> state_store now passes
        let _store = SqliteStore::open(&cfg.db_path(repo.path())).unwrap();
        let report2 = run_doctor(repo.path()).await;
        assert!(report2.passed);
        assert_eq!(
            find_check(&report2, "state_store").status,
            DoctorStatus::Pass
        );
        assert_eq!(report2.fail_count(), 0);
        assert_eq!(report2.warn_count(), 0);
    }

    #[tokio::test]
    async fn doctor_fails_when_base_branch_is_missing() {
        let repo = init_repo();
        let mut cfg = valid_config();
        cfg.factory.base_branch = "nonexistent-branch".to_string();
        cfg.save_to_repo(repo.path()).unwrap();

        let report = run_doctor(repo.path()).await;
        assert!(!report.passed);
        assert_eq!(
            find_check(&report, "base_branch").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "default_worker").status,
            DoctorStatus::Pass
        );
    }

    #[tokio::test]
    async fn doctor_fails_when_worker_binary_is_missing() {
        let repo = init_repo();
        let mut cfg = valid_config();
        cfg.worker.profiles.insert(
            "shell-test".to_string(),
            WorkerProfile {
                kind: WorkerKind::Shell,
                command: Some("definitely-not-a-real-binary-factory-doctor-test".to_string()),
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            },
        );
        cfg.save_to_repo(repo.path()).unwrap();

        let report = run_doctor(repo.path()).await;
        assert!(!report.passed);
        assert_eq!(
            find_check(&report, "default_worker").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "base_branch").status,
            DoctorStatus::Pass
        );
    }

    #[tokio::test]
    async fn doctor_handles_missing_config_and_non_git_dir_cleanly() {
        let dir = TempDir::new().unwrap();
        let report = run_doctor(dir.path()).await;
        assert!(!report.passed);
        assert_eq!(
            find_check(&report, "git_repository").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "configuration").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "base_branch").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "default_worker").status,
            DoctorStatus::Fail
        );
        assert_eq!(
            find_check(&report, "state_store").status,
            DoctorStatus::Warn
        );
        assert_eq!(
            find_check(&report, "verification_checks").status,
            DoctorStatus::Warn
        );
    }

    #[tokio::test]
    async fn doctor_warns_on_dirty_tracked_files_and_no_verification_checks() {
        let repo = init_repo();
        let mut cfg = valid_config();
        cfg.verification.checks.clear();
        cfg.verification.holdout_checks.clear();
        cfg.save_to_repo(repo.path()).unwrap();

        // Modify a tracked file without committing
        std::fs::write(repo.path().join("README.md"), "# Modified\n").unwrap();

        let report = run_doctor(repo.path()).await;
        assert!(report.passed, "warnings alone should not fail report");
        assert_eq!(
            find_check(&report, "git_repository").status,
            DoctorStatus::Warn
        );
        assert_eq!(
            find_check(&report, "verification_checks").status,
            DoctorStatus::Warn
        );
    }

    #[tokio::test]
    async fn doctor_fails_on_corrupt_state_store() {
        let repo = init_repo();
        let cfg = valid_config();
        cfg.save_to_repo(repo.path()).unwrap();

        let db_path = cfg.db_path(repo.path());
        std::fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        std::fs::write(&db_path, b"not a valid sqlite database").unwrap();

        let report = run_doctor(repo.path()).await;
        assert!(!report.passed);
        assert_eq!(
            find_check(&report, "state_store").status,
            DoctorStatus::Fail
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn doctor_validates_explicit_executable_path_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let repo = init_repo();
        let script_path = repo.path().join("bin/my-worker.sh");
        std::fs::create_dir_all(script_path.parent().unwrap()).unwrap();
        std::fs::write(&script_path, "#!/bin/sh\nexit 0\n").unwrap();

        let mut cfg = valid_config();
        cfg.worker.profiles.insert(
            "shell-test".to_string(),
            WorkerProfile {
                kind: WorkerKind::Shell,
                command: Some("./bin/my-worker.sh".to_string()),
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            },
        );
        cfg.save_to_repo(repo.path()).unwrap();

        // Not executable yet -> Fail
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o644);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let report_fail = run_doctor(repo.path()).await;
        assert!(!report_fail.passed);
        assert_eq!(
            find_check(&report_fail, "default_worker").status,
            DoctorStatus::Fail
        );

        // Make executable -> Pass
        let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script_path, perms).unwrap();

        let report_pass = run_doctor(repo.path()).await;
        assert!(report_pass.passed);
        assert_eq!(
            find_check(&report_pass, "default_worker").status,
            DoctorStatus::Pass
        );
    }
}
