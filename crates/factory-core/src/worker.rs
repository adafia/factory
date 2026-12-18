use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::process::Command;

use crate::config::{WorkerKind, WorkerProfile};
use crate::error::{FactoryError, Result};
use crate::model::WorkItem;

#[derive(Debug, Clone)]
pub struct WorkerRequest {
    pub task: WorkItem,
    pub attempt_num: u32,
    pub workdir: PathBuf,
    pub prompt: String,
    pub prompt_file: PathBuf,
    pub log_file: PathBuf,
    pub timeout: Duration,
}

#[derive(Debug, Clone)]
pub struct WorkerOutcome {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

/// The Worker primitive: executes a coding agent/loop inside a sandboxed worktree.
#[async_trait]
pub trait Worker: Send + Sync {
    fn name(&self) -> &str;
    async fn execute(&self, req: &WorkerRequest) -> Result<WorkerOutcome>;
}

/// Process-based worker wrapping coding CLIs (`claude`, `codex`, `gemini`) or any shell command.
pub struct CliWorker {
    name: String,
    profile: WorkerProfile,
}

impl CliWorker {
    pub fn new(name: String, profile: WorkerProfile) -> Self {
        Self { name, profile }
    }

    fn build_command(&self, req: &WorkerRequest) -> (String, Vec<String>) {
        let prompt_file_str = req.prompt_file.to_string_lossy().to_string();
        let workdir_str = req.workdir.to_string_lossy().to_string();

        let expand = |arg: &str| -> String {
            arg.replace("{prompt}", &req.prompt)
                .replace("{prompt_file}", &prompt_file_str)
                .replace("{worktree}", &workdir_str)
                .replace("{task_id}", &req.task.id)
        };

        match self.profile.kind {
            WorkerKind::Agy => {
                let bin = self
                    .profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "agy".to_string());
                let mut args = vec!["--disable-slash-commands".to_string()];
                args.extend(self.profile.args.iter().map(|a| expand(a)));
                args.push("-p".to_string());
                args.push(req.prompt.clone());
                (bin, args)
            }
            WorkerKind::Claude => {
                let bin = self
                    .profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "claude".to_string());
                let mut args: Vec<String> = self.profile.args.iter().map(|a| expand(a)).collect();
                args.push("-p".to_string());
                args.push(req.prompt.clone());
                (bin, args)
            }
            WorkerKind::Codex => {
                let bin = self
                    .profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "codex".to_string());
                let mut args = vec!["exec".to_string()];
                args.extend(self.profile.args.iter().map(|a| expand(a)));
                args.push(req.prompt.clone());
                (bin, args)
            }
            WorkerKind::Gemini => {
                let bin = self
                    .profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "gemini".to_string());
                let mut args: Vec<String> = self.profile.args.iter().map(|a| expand(a)).collect();
                args.push("-p".to_string());
                args.push(req.prompt.clone());
                (bin, args)
            }
            WorkerKind::Shell => {
                let bin = self
                    .profile
                    .command
                    .clone()
                    .unwrap_or_else(|| "sh".to_string());
                let args: Vec<String> = self.profile.args.iter().map(|a| expand(a)).collect();
                (bin, args)
            }
        }
    }
}

#[async_trait]
impl Worker for CliWorker {
    fn name(&self) -> &str {
        &self.name
    }

    async fn execute(&self, req: &WorkerRequest) -> Result<WorkerOutcome> {
        if let Some(parent) = req.prompt_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Some(parent) = req.log_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&req.prompt_file, &req.prompt)?;

        let (bin, args) = self.build_command(req);
        let timeout = self
            .profile
            .timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(req.timeout);

        let mut cmd = Command::new(&bin);
        cmd.args(&args)
            .current_dir(&req.workdir)
            .env("FACTORY_TASK_ID", &req.task.id)
            .env("FACTORY_ATTEMPT", req.attempt_num.to_string())
            .env("FACTORY_PROMPT_FILE", &req.prompt_file)
            // Explicitly ensure holdout path is never leaked to the worker environment
            .env_remove("FACTORY_HOLDOUT_DIR")
            .kill_on_drop(true);

        for (k, v) in &self.profile.env {
            cmd.env(k, v);
        }

        let start = Instant::now();
        let output = match tokio::time::timeout(timeout, cmd.output()).await {
            Ok(res) => res.map_err(|e| {
                FactoryError::Worker(format!("failed to spawn worker `{}` ({bin}): {e}", self.name))
            })?,
            Err(_) => {
                let msg = format!(
                    "worker `{}` timed out after {}s\n",
                    self.name,
                    timeout.as_secs()
                );
                let _ = write_log(&req.log_file, &bin, &args, &msg, "");
                return Err(FactoryError::Timeout(timeout.as_secs()));
            }
        };

        let duration_ms = start.elapsed().as_millis() as u64;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        write_log(&req.log_file, &bin, &args, &stdout, &stderr)?;

        Ok(WorkerOutcome {
            success: output.status.success(),
            exit_code: output.status.code(),
            stdout,
            stderr,
            duration_ms,
        })
    }
}

fn write_log(path: &Path, bin: &str, args: &[String], stdout: &str, stderr: &str) -> Result<()> {
    let mut buf = String::new();
    buf.push_str(&format!("$ {bin} {}\n", args.join(" ")));
    buf.push_str("--- STDOUT ---\n");
    buf.push_str(stdout);
    if !stdout.ends_with('\n') {
        buf.push('\n');
    }
    buf.push_str("--- STDERR ---\n");
    buf.push_str(stderr);
    if !stderr.ends_with('\n') {
        buf.push('\n');
    }
    std::fs::write(path, buf)?;
    Ok(())
}
