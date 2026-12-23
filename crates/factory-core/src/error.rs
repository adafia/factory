use thiserror::Error;

pub type Result<T> = std::result::Result<T, FactoryError>;

#[derive(Debug, Error)]
pub enum FactoryError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("TOML parse error: {0}")]
    TomlDe(#[from] toml::de::Error),

    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),

    #[error("YAML parse error: {0}")]
    YamlDe(#[from] serde_yaml_ng::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Spec parse error: {0}")]
    SpecParse(String),

    #[error("Invalid task ID: {0}")]
    InvalidTaskId(String),

    #[error("Invalid dependency: {0}")]
    InvalidDependency(String),

    #[error("Dependency cycle detected: {0}")]
    DependencyCycle(String),

    #[error("Watch lock error: {0}")]
    WatchLock(String),

    #[error("Task not found: {0}")]
    NotFound(String),

    #[error("Invalid state transition for task {task_id}: {from} -> {to}")]
    InvalidTransition {
        task_id: String,
        from: String,
        to: String,
    },

    #[error("Git error: {0}")]
    Git(String),

    #[error("Sandbox error: {0}")]
    Sandbox(String),

    #[error("Worker error: {0}")]
    Worker(String),

    #[error("Verification error: {0}")]
    Verification(String),

    #[error("Integration error: {0}")]
    Integration(String),

    #[error("Update error: {0}")]
    Update(String),

    #[error("Operation timed out after {0}s")]
    Timeout(u64),
}
