use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{CheckSpec, WorkerKind, WorkerProfile};
use crate::doctor::resolve_executable;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedWorker {
    pub name: String,
    pub kind: WorkerKind,
    pub binary: String,
    pub resolved_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedStack {
    pub name: String,
    pub checks: Vec<CheckSpec>,
}

/// Scans `PATH` for supported coding CLI workers in priority order.
pub fn detect_installed_workers() -> Vec<DetectedWorker> {
    let candidates = [
        ("agy", WorkerKind::Agy, "agy"),
        ("claude", WorkerKind::Claude, "claude"),
        ("codex", WorkerKind::Codex, "codex"),
        ("gemini", WorkerKind::Gemini, "gemini"),
    ];

    let mut found = Vec::new();
    for (name, kind, bin) in candidates {
        if let Some(resolved_path) = resolve_executable(bin, Path::new(".")) {
            found.push(DetectedWorker {
                name: name.to_string(),
                kind,
                binary: bin.to_string(),
                resolved_path,
            });
        }
    }
    found
}

/// Builds sensible default worker profiles (including non-interactive flags where needed).
pub fn default_worker_profiles() -> HashMap<String, WorkerProfile> {
    let mut profiles = HashMap::new();
    profiles.insert(
        "agy".to_string(),
        WorkerProfile {
            kind: WorkerKind::Agy,
            command: None,
            args: vec!["--dangerously-skip-permissions".to_string()],
            env: HashMap::new(),
            timeout_secs: None,
        },
    );
    profiles.insert(
        "claude".to_string(),
        WorkerProfile {
            kind: WorkerKind::Claude,
            command: None,
            args: vec!["--dangerously-skip-permissions".to_string()],
            env: HashMap::new(),
            timeout_secs: None,
        },
    );
    profiles.insert(
        "codex".to_string(),
        WorkerProfile {
            kind: WorkerKind::Codex,
            command: None,
            args: vec![],
            env: HashMap::new(),
            timeout_secs: None,
        },
    );
    profiles.insert(
        "gemini".to_string(),
        WorkerProfile {
            kind: WorkerKind::Gemini,
            command: None,
            args: vec![],
            env: HashMap::new(),
            timeout_secs: None,
        },
    );
    profiles
}

/// Inspects standard project manifests in `repo_root` to detect languages, package managers,
/// and recommended verification checks without running any external commands.
pub fn detect_project_stacks(repo_root: &Path) -> Vec<DetectedStack> {
    let mut stacks = Vec::new();

    if let Some(node) = detect_node_stack(repo_root) {
        stacks.push(node);
    }
    if let Some(rust) = detect_rust_stack(repo_root) {
        stacks.push(rust);
    }
    if let Some(go) = detect_go_stack(repo_root) {
        stacks.push(go);
    }
    if let Some(python) = detect_python_stack(repo_root) {
        stacks.push(python);
    }

    if stacks.is_empty()
        && let Some(fallback) = detect_task_runner_fallback(repo_root)
    {
        stacks.push(fallback);
    }

    stacks
}

fn detect_node_stack(repo_root: &Path) -> Option<DetectedStack> {
    let pkg_path = repo_root.join("package.json");
    if !pkg_path.is_file() {
        return None;
    }

    let pm = if repo_root.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if repo_root.join("yarn.lock").is_file() {
        "yarn"
    } else if repo_root.join("bun.lock").is_file() || repo_root.join("bun.lockb").is_file() {
        "bun"
    } else {
        "npm"
    };

    let raw = std::fs::read_to_string(&pkg_path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let scripts = json.get("scripts").and_then(|s| s.as_object());

    let mut checks = Vec::new();
    if let Some(scripts) = scripts {
        let preferred = [
            ("typecheck", "typecheck"),
            ("check-types", "typecheck"),
            ("lint", "lint"),
            ("test", "test"),
            ("build", "build"),
        ];

        let mut added_names = std::collections::HashSet::new();
        for (script_key, check_name) in preferred {
            if added_names.contains(check_name) {
                continue;
            }
            if let Some(cmd_str) = scripts.get(script_key).and_then(|v| v.as_str()) {
                // Skip npm's default placeholder test script
                if script_key == "test" && cmd_str.contains("no test specified") {
                    continue;
                }
                let command = if script_key == "test" {
                    format!("{pm} test")
                } else {
                    format!("{pm} run {script_key}")
                };
                checks.push(CheckSpec {
                    name: check_name.to_string(),
                    command,
                    timeout_secs: 300,
                    overlay_files: vec![],
                });
                added_names.insert(check_name);
            }
        }
    }

    Some(DetectedStack {
        name: format!("node ({pm})"),
        checks,
    })
}

fn detect_rust_stack(repo_root: &Path) -> Option<DetectedStack> {
    if !repo_root.join("Cargo.toml").is_file() {
        return None;
    }
    Some(DetectedStack {
        name: "rust (cargo)".to_string(),
        checks: vec![CheckSpec {
            name: "cargo-test".to_string(),
            command: "cargo test".to_string(),
            timeout_secs: 300,
            overlay_files: vec![],
        }],
    })
}

fn detect_go_stack(repo_root: &Path) -> Option<DetectedStack> {
    if !repo_root.join("go.mod").is_file() {
        return None;
    }
    Some(DetectedStack {
        name: "go".to_string(),
        checks: vec![CheckSpec {
            name: "go-test".to_string(),
            command: "go test ./...".to_string(),
            timeout_secs: 300,
            overlay_files: vec![],
        }],
    })
}

fn detect_python_stack(repo_root: &Path) -> Option<DetectedStack> {
    let pyproject = repo_root.join("pyproject.toml");
    let pytest_ini = repo_root.join("pytest.ini");
    let has_requirements = repo_root.join("requirements.txt").is_file();
    if !pyproject.is_file() && !pytest_ini.is_file() && !has_requirements {
        return None;
    }

    let uses_uv = repo_root.join("uv.lock").is_file();
    let pyproject_text = std::fs::read_to_string(&pyproject).unwrap_or_default();
    let has_pytest = pytest_ini.is_file()
        || pyproject_text.contains("pytest")
        || repo_root.join("tests").is_dir();

    let mut checks = Vec::new();
    if has_pytest {
        let command = if uses_uv {
            "uv run pytest".to_string()
        } else {
            "pytest".to_string()
        };
        checks.push(CheckSpec {
            name: "pytest".to_string(),
            command,
            timeout_secs: 300,
            overlay_files: vec![],
        });
    }

    let name = if uses_uv {
        "python (uv)".to_string()
    } else {
        "python".to_string()
    };
    Some(DetectedStack { name, checks })
}

fn detect_task_runner_fallback(repo_root: &Path) -> Option<DetectedStack> {
    let justfile = repo_root.join("justfile");
    if justfile.is_file()
        && let Ok(raw) = std::fs::read_to_string(&justfile)
        && raw
            .lines()
            .any(|l| l.starts_with("test:") || l.starts_with("test "))
    {
        return Some(DetectedStack {
            name: "just".to_string(),
            checks: vec![CheckSpec {
                name: "test".to_string(),
                command: "just test".to_string(),
                timeout_secs: 300,
                overlay_files: vec![],
            }],
        });
    }

    let makefile = repo_root.join("Makefile");
    if makefile.is_file()
        && let Ok(raw) = std::fs::read_to_string(&makefile)
        && raw.lines().any(|l| l.starts_with("test:"))
    {
        return Some(DetectedStack {
            name: "make".to_string(),
            checks: vec![CheckSpec {
                name: "test".to_string(),
                command: "make test".to_string(),
                timeout_secs: 300,
                overlay_files: vec![],
            }],
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn detects_node_pnpm_scripts_and_skips_npm_placeholder() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("pnpm-lock.yaml"),
            "lockfileVersion: '9.0'\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{
  "name": "demo",
  "scripts": {
    "typecheck": "tsc --noEmit",
    "lint": "eslint .",
    "test": "vitest run",
    "build": "vite build"
  }
}"#,
        )
        .unwrap();

        let stacks = detect_project_stacks(dir.path());
        assert_eq!(stacks.len(), 1);
        assert_eq!(stacks[0].name, "node (pnpm)");
        let cmds: Vec<(&str, &str)> = stacks[0]
            .checks
            .iter()
            .map(|c| (c.name.as_str(), c.command.as_str()))
            .collect();
        assert_eq!(
            cmds,
            vec![
                ("typecheck", "pnpm run typecheck"),
                ("lint", "pnpm run lint"),
                ("test", "pnpm test"),
                ("build", "pnpm run build"),
            ]
        );

        // Placeholder npm test script should be skipped
        let dir2 = TempDir::new().unwrap();
        std::fs::write(
            dir2.path().join("package.json"),
            r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#,
        )
        .unwrap();
        let stacks2 = detect_project_stacks(dir2.path());
        assert_eq!(stacks2.len(), 1);
        assert!(stacks2[0].checks.is_empty());
    }

    #[test]
    fn detects_rust_go_python_and_empty_greenfield() {
        let rust_dir = TempDir::new().unwrap();
        std::fs::write(rust_dir.path().join("Cargo.toml"), "[package]\nname='a'\n").unwrap();
        let stacks = detect_project_stacks(rust_dir.path());
        assert_eq!(stacks[0].name, "rust (cargo)");
        assert_eq!(stacks[0].checks[0].command, "cargo test");

        let go_dir = TempDir::new().unwrap();
        std::fs::write(go_dir.path().join("go.mod"), "module example.com/a\n").unwrap();
        let stacks = detect_project_stacks(go_dir.path());
        assert_eq!(stacks[0].name, "go");
        assert_eq!(stacks[0].checks[0].command, "go test ./...");

        let py_dir = TempDir::new().unwrap();
        std::fs::write(
            py_dir.path().join("pyproject.toml"),
            "[tool.pytest.ini_options]\n",
        )
        .unwrap();
        std::fs::write(py_dir.path().join("uv.lock"), "version = 1\n").unwrap();
        let stacks = detect_project_stacks(py_dir.path());
        assert_eq!(stacks[0].name, "python (uv)");
        assert_eq!(stacks[0].checks[0].command, "uv run pytest");

        let empty_dir = TempDir::new().unwrap();
        assert!(detect_project_stacks(empty_dir.path()).is_empty());
    }
}
