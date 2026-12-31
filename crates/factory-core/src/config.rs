use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{FactoryError, Result};
use crate::paths::{RepoPaths, StorageMode, resolve_repo_paths};

pub const DEFAULT_CONFIG_FILENAME: &str = "factory.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FactoryConfig {
    #[serde(default)]
    pub factory: CoreSettings,
    #[serde(default)]
    pub context: ContextSettings,
    #[serde(default)]
    pub worker: WorkerSettings,
    #[serde(default)]
    pub verification: VerificationSettings,
    #[serde(default)]
    pub integration: IntegrationSettings,
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub retention: RetentionSettings,
}

impl FactoryConfig {
    pub fn load_from_repo(repo_root: &Path) -> Result<Self> {
        let paths = resolve_repo_paths(repo_root)?;
        Self::load_for_paths(&paths)
    }

    /// Loads `factory.toml` for the resolved storage mode and, in Shared mode,
    /// deep-merges `<data_dir>/repos/<key>/factory.local.toml` if present.
    pub fn load_for_paths(paths: &RepoPaths) -> Result<Self> {
        if !paths.config_path.exists() {
            return Err(FactoryError::Config(format!(
                "missing {} (run `factory init` first)",
                paths.config_path.display()
            )));
        }
        let raw = std::fs::read_to_string(&paths.config_path)?;
        let mut base_val: toml::Value = toml::from_str(&raw)?;

        if paths.mode == StorageMode::Shared && paths.local_override_path.exists() {
            let local_raw = std::fs::read_to_string(&paths.local_override_path)?;
            let local_val: toml::Value = toml::from_str(&local_raw)?;
            merge_toml_values(&mut base_val, local_val);
        }

        let cfg: Self = base_val.try_into()?;
        Ok(cfg)
    }

    pub fn save_to_repo(&self, repo_root: &Path) -> Result<PathBuf> {
        let path = repo_root.join(DEFAULT_CONFIG_FILENAME);
        let raw = toml::to_string_pretty(self)?;
        std::fs::write(&path, raw)?;
        Ok(path)
    }

    pub fn save_to_path(&self, path: &Path) -> Result<PathBuf> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let raw = toml::to_string_pretty(self)?;
        std::fs::write(path, raw)?;
        Ok(path.to_path_buf())
    }

    fn explicit_state_dir(&self, repo_root: &Path) -> Option<PathBuf> {
        self.factory.state_dir.as_ref().map(|dir| {
            if dir.is_absolute() {
                dir.clone()
            } else {
                repo_root.join(dir)
            }
        })
    }

    /// Returns the durable directory for `factory.db` and `holdouts/` (either explicit
    /// `factory.state_dir` or `<data_dir>/repos/<key>`).
    pub fn state_dir(&self, repo_root: &Path) -> PathBuf {
        if let Some(dir) = self.explicit_state_dir(repo_root) {
            return dir;
        }
        resolve_repo_paths(repo_root)
            .map(|p| p.data_dir)
            .unwrap_or_else(|_| repo_root.join(".factory"))
    }

    /// Returns the disposable cache directory for `worktrees/`, `logs/`, and `watch.lock`
    /// (either explicit `factory.state_dir` or `<cache_dir>/repos/<key>`).
    pub fn cache_dir(&self, repo_root: &Path) -> PathBuf {
        if let Some(dir) = self.explicit_state_dir(repo_root) {
            return dir;
        }
        resolve_repo_paths(repo_root)
            .map(|p| p.cache_dir)
            .unwrap_or_else(|_| repo_root.join(".factory"))
    }

    pub fn db_path(&self, repo_root: &Path) -> PathBuf {
        self.state_dir(repo_root).join("factory.db")
    }

    pub fn watch_lock_path(&self, repo_root: &Path) -> PathBuf {
        self.cache_dir(repo_root).join("watch.lock")
    }

    pub fn worktrees_dir(&self, repo_root: &Path) -> PathBuf {
        self.cache_dir(repo_root).join("worktrees")
    }

    pub fn logs_dir(&self, repo_root: &Path) -> PathBuf {
        self.cache_dir(repo_root).join("logs")
    }

    pub fn holdout_dir(&self, repo_root: &Path) -> PathBuf {
        match &self.verification.holdout_dir {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => repo_root.join(p),
            None => self.state_dir(repo_root).join("holdouts"),
        }
    }

    pub fn resolve_worker_profile(
        &self,
        requested: Option<&str>,
    ) -> Result<(String, WorkerProfile)> {
        let name = requested
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.worker.default)
            .to_string();

        if let Some(profile) = self.worker.profiles.get(&name) {
            return Ok((name, profile.clone()));
        }

        // Fall back to built-in conventions for well-known coding CLIs
        let builtin = match name.as_str() {
            "agy" => Some(WorkerProfile {
                kind: WorkerKind::Agy,
                command: None,
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            }),
            "claude" => Some(WorkerProfile {
                kind: WorkerKind::Claude,
                command: None,
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            }),
            "codex" => Some(WorkerProfile {
                kind: WorkerKind::Codex,
                command: None,
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            }),
            "gemini" => Some(WorkerProfile {
                kind: WorkerKind::Gemini,
                command: None,
                args: vec![],
                env: HashMap::new(),
                timeout_secs: None,
            }),
            _ => None,
        };

        builtin
            .map(|p| (name.clone(), p))
            .ok_or_else(|| FactoryError::Config(format!("unknown worker profile `{name}`")))
    }

    pub fn sample_toml() -> &'static str {
        r#"[factory]
base_branch = "main"
# Omit state_dir to keep worktrees/logs in your OS cache dir and DB/holdouts in your OS data dir.
# state_dir = ".factory"
concurrency = 2
default_max_attempts = 3
default_timeout_secs = 600
poll_interval_ms = 2000

[context]
steering_files = ["AGENTS.md", "CLAUDE.md"]
max_feedback_chars = 12000

[worker]
default = "agy"

[worker.profiles.agy]
kind = "agy"
# command = "agy"
# args = ["--dangerously-skip-permissions"]

[worker.profiles.claude]
kind = "claude"
# command = "claude"
# args = ["--dangerously-skip-permissions"]

[worker.profiles.codex]
kind = "codex"
# command = "codex"

[worker.profiles.gemini]
kind = "gemini"
# command = "gemini"

# Example custom shell worker (great for scripts or testing):
# [worker.profiles.custom]
# kind = "shell"
# command = "sh"
# args = ["-c", "cat {prompt_file} && your-agent-script"]

[verification]
# Repo checks run inside the task worktree after the worker finishes.
# [[verification.checks]]
# name = "test"
# command = "cargo test"
# timeout_secs = 300

# Holdout checks can reference $FACTORY_HOLDOUT_DIR, which is never exposed to the worker.
# [[verification.holdout_checks]]
# name = "acceptance"
# command = "sh $FACTORY_HOLDOUT_DIR/verify.sh"
# timeout_secs = 120

[integration]
mode = "local_merge" # "local_merge" or "branch_only"
branch_prefix = "feat/"
rebase = true
reverify_after_rebase = true
cleanup_worktree = true

[policy]
require_approval = true

[retention]
max_log_age_days = 14
max_failed_worktree_age_days = 7
"#
    }

    /// Sample configuration for Private (zero-footprint) mode, defaulting to
    /// `branch_only` integration and clean branch prefixes for upstream PRs.
    pub fn sample_private_toml() -> String {
        Self::sample_toml().replace(
            "mode = \"local_merge\" # \"local_merge\" or \"branch_only\"",
            "mode = \"branch_only\" # \"branch_only\" or \"local_merge\"",
        )
    }
}

fn merge_toml_values(base: &mut toml::Value, overlay: toml::Value) {
    match (base, overlay) {
        (toml::Value::Table(base_map), toml::Value::Table(overlay_map)) => {
            for (k, v) in overlay_map {
                match base_map.get_mut(&k) {
                    Some(existing) => merge_toml_values(existing, v),
                    None => {
                        base_map.insert(k, v);
                    }
                }
            }
        }
        (slot, new_val) => {
            *slot = new_val;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreSettings {
    #[serde(default = "default_base_branch")]
    pub base_branch: String,
    #[serde(default)]
    pub state_dir: Option<PathBuf>,
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    #[serde(default = "default_max_attempts")]
    pub default_max_attempts: u32,
    #[serde(default = "default_timeout_secs")]
    pub default_timeout_secs: u64,
    #[serde(default = "default_poll_interval_ms")]
    pub poll_interval_ms: u64,
}

impl Default for CoreSettings {
    fn default() -> Self {
        Self {
            base_branch: default_base_branch(),
            state_dir: Some(PathBuf::from(".factory")),
            concurrency: default_concurrency(),
            default_max_attempts: default_max_attempts(),
            default_timeout_secs: default_timeout_secs(),
            poll_interval_ms: default_poll_interval_ms(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSettings {
    #[serde(default = "default_steering_files")]
    pub steering_files: Vec<String>,
    #[serde(default = "default_max_feedback_chars")]
    pub max_feedback_chars: usize,
}

impl Default for ContextSettings {
    fn default() -> Self {
        Self {
            steering_files: default_steering_files(),
            max_feedback_chars: default_max_feedback_chars(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSettings {
    #[serde(default = "default_worker_name")]
    pub default: String,
    #[serde(default)]
    pub profiles: HashMap<String, WorkerProfile>,
}

impl Default for WorkerSettings {
    fn default() -> Self {
        Self {
            default: default_worker_name(),
            profiles: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WorkerKind {
    Agy,
    Claude,
    Codex,
    Gemini,
    Shell,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerProfile {
    pub kind: WorkerKind,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

impl WorkerProfile {
    pub fn effective_command(&self) -> &str {
        match &self.command {
            Some(cmd) => cmd.as_str(),
            None => match self.kind {
                WorkerKind::Agy => "agy",
                WorkerKind::Claude => "claude",
                WorkerKind::Codex => "codex",
                WorkerKind::Gemini => "gemini",
                WorkerKind::Shell => {
                    if cfg!(windows) {
                        "cmd"
                    } else {
                        "sh"
                    }
                }
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VerificationSettings {
    #[serde(default)]
    pub holdout_dir: Option<PathBuf>,
    #[serde(default)]
    pub checks: Vec<CheckSpec>,
    #[serde(default)]
    pub holdout_checks: Vec<CheckSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HoldoutOverlay {
    /// Relative path inside `$FACTORY_HOLDOUT_DIR` (e.g. `add-auth/auth.holdout.test.ts`).
    pub source: String,
    /// Relative destination path inside the task worktree (e.g. `tests/__holdout__/auth.test.ts`).
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckSpec {
    pub name: String,
    pub command: String,
    #[serde(default = "default_check_timeout_secs")]
    pub timeout_secs: u64,
    /// Optional holdout files temporarily overlaid into the worktree during Tier 2 verification
    /// and guaranteed to be removed immediately after the check finishes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlay_files: Vec<HoldoutOverlay>,
}

impl CheckSpec {
    pub fn new(name: impl Into<String>, command: impl Into<String>, timeout_secs: u64) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            timeout_secs,
            overlay_files: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IntegrationMode {
    LocalMerge,
    BranchOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationSettings {
    #[serde(default = "default_integration_mode")]
    pub mode: IntegrationMode,
    #[serde(default = "default_branch_prefix")]
    pub branch_prefix: String,
    #[serde(default = "default_true")]
    pub rebase: bool,
    #[serde(default = "default_true")]
    pub reverify_after_rebase: bool,
    #[serde(default = "default_true")]
    pub cleanup_worktree: bool,
}

impl Default for IntegrationSettings {
    fn default() -> Self {
        Self {
            mode: default_integration_mode(),
            branch_prefix: default_branch_prefix(),
            rebase: true,
            reverify_after_rebase: true,
            cleanup_worktree: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicySettings {
    #[serde(default = "default_true")]
    pub require_approval: bool,
}

impl Default for PolicySettings {
    fn default() -> Self {
        Self {
            require_approval: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetentionSettings {
    /// Remove terminal/orphaned task logs older than this many days (`0` disables auto-pruning).
    #[serde(default = "default_max_log_age_days")]
    pub max_log_age_days: u64,
    /// Remove failed task worktrees older than this many days (`0` disables auto-pruning).
    #[serde(default = "default_max_failed_worktree_age_days")]
    pub max_failed_worktree_age_days: u64,
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            max_log_age_days: default_max_log_age_days(),
            max_failed_worktree_age_days: default_max_failed_worktree_age_days(),
        }
    }
}

fn default_base_branch() -> String {
    "main".to_string()
}

fn default_max_log_age_days() -> u64 {
    14
}

fn default_max_failed_worktree_age_days() -> u64 {
    7
}

fn default_concurrency() -> usize {
    2
}

fn default_max_attempts() -> u32 {
    3
}

fn default_timeout_secs() -> u64 {
    600
}

fn default_poll_interval_ms() -> u64 {
    2000
}

fn default_steering_files() -> Vec<String> {
    vec!["AGENTS.md".to_string(), "CLAUDE.md".to_string()]
}

fn default_max_feedback_chars() -> usize {
    12_000
}

fn default_worker_name() -> String {
    "claude".to_string()
}

fn default_check_timeout_secs() -> u64 {
    300
}

fn default_integration_mode() -> IntegrationMode {
    IntegrationMode::LocalMerge
}

fn default_branch_prefix() -> String {
    "factory/".to_string()
}

fn default_true() -> bool {
    true
}
