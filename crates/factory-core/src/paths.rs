use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::DEFAULT_CONFIG_FILENAME;
use crate::error::{FactoryError, Result};
use crate::sandbox::strip_windows_verbatim;

pub const LOCAL_OVERRIDE_FILENAME: &str = "factory.local.toml";
pub const REPO_METADATA_FILENAME: &str = "repo.json";
pub const PRIVATE_STEERING_FILENAME: &str = "steering.md";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageMode {
    Private,
    Shared,
}

impl StorageMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Shared => "shared",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoMetadata {
    pub canonical_root: PathBuf,
    pub repo_key: String,
    pub mode: StorageMode,
    pub created_at: DateTime<Utc>,
    pub last_used_at: DateTime<Utc>,
}

/// Resolved durable (data) and disposable (cache) directories for a repository.
#[derive(Debug, Clone)]
pub struct RepoPaths {
    pub mode: StorageMode,
    pub repo_root: PathBuf,
    pub repo_key: String,
    /// Primary `factory.toml` path (repo root in Shared mode, `<data_dir>` in Private mode).
    pub config_path: PathBuf,
    /// Optional personal overlay (`factory.local.toml`) applied in Shared mode.
    pub local_override_path: PathBuf,
    /// Durable per-repo directory (`factory.toml`, `factory.db`, `specs/`, `holdouts/`, `steering.md`).
    pub data_dir: PathBuf,
    /// Disposable per-repo cache directory (`worktrees/`, `logs/`, `watch.lock`).
    pub cache_dir: PathBuf,
}

impl RepoPaths {
    pub fn metadata_path(&self) -> PathBuf {
        self.data_dir.join(REPO_METADATA_FILENAME)
    }

    pub fn private_steering_path(&self) -> PathBuf {
        self.data_dir.join(PRIVATE_STEERING_FILENAME)
    }

    pub fn default_db_path(&self) -> PathBuf {
        self.data_dir.join("factory.db")
    }

    pub fn default_holdout_dir(&self) -> PathBuf {
        self.data_dir.join("holdouts")
    }

    pub fn default_specs_dir(&self) -> PathBuf {
        self.data_dir.join("specs")
    }

    pub fn default_worktrees_dir(&self) -> PathBuf {
        self.cache_dir.join("worktrees")
    }

    pub fn default_logs_dir(&self) -> PathBuf {
        self.cache_dir.join("logs")
    }

    pub fn default_watch_lock_path(&self) -> PathBuf {
        self.cache_dir.join("watch.lock")
    }

    /// Writes or updates `repo.json` in `<data_dir>` so global GC can track this repository.
    pub fn touch_metadata(&self) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        let path = self.metadata_path();
        let now = Utc::now();
        let created_at = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RepoMetadata>(&raw).ok())
            .map(|m| m.created_at)
            .unwrap_or(now);

        let meta = RepoMetadata {
            canonical_root: self.repo_root.clone(),
            repo_key: self.repo_key.clone(),
            mode: self.mode,
            created_at,
            last_used_at: now,
        };
        std::fs::write(&path, serde_json::to_string_pretty(&meta)?)?;
        Ok(())
    }
}

/// Returns the root directory for durable `factory` data.
///
/// Resolution order:
/// 1. `FACTORY_DATA_DIR` env var (explicit override)
/// 2. `$XDG_DATA_HOME/factory` (if `XDG_DATA_HOME` is set and non-empty)
/// 3. Native OS default:
///    - macOS: `~/Library/Application Support/factory`
///    - Windows: `%LOCALAPPDATA%\factory\data`
///    - Linux/Unix: `~/.local/share/factory`
pub fn global_data_dir() -> Result<PathBuf> {
    if let Some(dir) = non_empty_env_path("FACTORY_DATA_DIR") {
        return Ok(dir);
    }

    #[cfg(not(windows))]
    if let Some(xdg) = non_empty_env_path("XDG_DATA_HOME") {
        return Ok(xdg.join("factory"));
    }

    #[cfg(target_os = "macos")]
    {
        Ok(home_dir()?
            .join("Library")
            .join("Application Support")
            .join("factory"))
    }
    #[cfg(windows)]
    {
        Ok(windows_local_app_data()?.join("factory").join("data"))
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        Ok(home_dir()?.join(".local").join("share").join("factory"))
    }
}

/// Returns the root directory for disposable `factory` caches (worktrees, logs, locks).
///
/// Resolution order:
/// 1. `FACTORY_CACHE_DIR` env var (explicit override)
/// 2. `$XDG_CACHE_HOME/factory` (if `XDG_CACHE_HOME` is set and non-empty)
/// 3. Native OS default:
///    - macOS: `~/Library/Caches/factory`
///    - Windows: `%LOCALAPPDATA%\factory\cache`
///    - Linux/Unix: `~/.cache/factory`
pub fn global_cache_dir() -> Result<PathBuf> {
    if let Some(dir) = non_empty_env_path("FACTORY_CACHE_DIR") {
        return Ok(dir);
    }

    #[cfg(not(windows))]
    if let Some(xdg) = non_empty_env_path("XDG_CACHE_HOME") {
        return Ok(xdg.join("factory"));
    }

    #[cfg(target_os = "macos")]
    {
        Ok(home_dir()?.join("Library").join("Caches").join("factory"))
    }
    #[cfg(windows)]
    {
        Ok(windows_local_app_data()?.join("factory").join("cache"))
    }
    #[cfg(all(not(target_os = "macos"), not(windows)))]
    {
        Ok(home_dir()?.join(".cache").join("factory"))
    }
}

/// Computes a stable, collision-resistant key (`<basename>-<sha256[..12]>`) for a repository root.
pub fn repo_key_for(repo_root: &Path) -> String {
    let canonical = repo_root
        .canonicalize()
        .map(strip_windows_verbatim)
        .unwrap_or_else(|_| repo_root.to_path_buf());

    let raw_name = canonical
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".to_string());

    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 24 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let prefix = if slug.is_empty() { "repo" } else { slug };

    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let mut hex = String::with_capacity(12);
    for b in &digest[..6] {
        hex.push_str(&format!("{b:02x}"));
    }

    format!("{prefix}-{hex}")
}

/// Builds `RepoPaths` for an explicit `StorageMode`.
pub fn repo_paths_for_mode(repo_root: &Path, mode: StorageMode) -> Result<RepoPaths> {
    let canonical = repo_root
        .canonicalize()
        .map(strip_windows_verbatim)
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let repo_key = repo_key_for(&canonical);
    let data_dir = global_data_dir()?.join("repos").join(&repo_key);
    let cache_dir = global_cache_dir()?.join("repos").join(&repo_key);

    let config_path = match mode {
        StorageMode::Shared => canonical.join(DEFAULT_CONFIG_FILENAME),
        StorageMode::Private => data_dir.join(DEFAULT_CONFIG_FILENAME),
    };
    let local_override_path = data_dir.join(LOCAL_OVERRIDE_FILENAME);

    Ok(RepoPaths {
        mode,
        repo_root: canonical,
        repo_key,
        config_path,
        local_override_path,
        data_dir,
        cache_dir,
    })
}

/// Resolves whether a repository is configured in Shared mode (`<repo>/factory.toml`)
/// or Private mode (`<data_dir>/repos/<repo-key>/factory.toml`).
///
/// If neither config file exists yet, returns `RepoPaths` in `StorageMode::Private`
/// (with `config_path` pointing to the non-existent private config file).
pub fn resolve_repo_paths(repo_root: &Path) -> Result<RepoPaths> {
    let shared_cfg = repo_root.join(DEFAULT_CONFIG_FILENAME);
    if shared_cfg.exists() {
        return repo_paths_for_mode(repo_root, StorageMode::Shared);
    }
    repo_paths_for_mode(repo_root, StorageMode::Private)
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(not(windows))]
fn home_dir() -> Result<PathBuf> {
    non_empty_env_path("HOME").ok_or_else(|| {
        FactoryError::Config(
            "HOME environment variable is not set; set FACTORY_DATA_DIR / FACTORY_CACHE_DIR"
                .to_string(),
        )
    })
}

#[cfg(windows)]
fn windows_local_app_data() -> Result<PathBuf> {
    non_empty_env_path("LOCALAPPDATA")
        .or_else(|| non_empty_env_path("USERPROFILE").map(|p| p.join("AppData").join("Local")))
        .ok_or_else(|| {
            FactoryError::Config(
                "LOCALAPPDATA environment variable is not set; set FACTORY_DATA_DIR / FACTORY_CACHE_DIR"
                    .to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_key_is_deterministic_and_safe() {
        let dir = tempfile::TempDir::new().unwrap();
        let k1 = repo_key_for(dir.path());
        let k2 = repo_key_for(dir.path());
        assert_eq!(k1, k2);
        assert!(
            k1.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        );
        assert!(k1.len() >= 14);
    }

    #[test]
    fn resolve_prefers_shared_when_repo_factory_toml_exists() {
        let dir = tempfile::TempDir::new().unwrap();
        let private_paths = resolve_repo_paths(dir.path()).unwrap();
        assert_eq!(private_paths.mode, StorageMode::Private);

        std::fs::write(dir.path().join(DEFAULT_CONFIG_FILENAME), "[factory]\n").unwrap();
        let shared_paths = resolve_repo_paths(dir.path()).unwrap();
        assert_eq!(shared_paths.mode, StorageMode::Shared);
        assert_eq!(
            shared_paths.config_path,
            shared_paths.repo_root.join(DEFAULT_CONFIG_FILENAME)
        );
    }
}
