use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::config::CheckSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Preparing,
    Running,
    Verifying,
    AwaitingApproval,
    Integrating,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Running => "running",
            Self::Verifying => "verifying",
            Self::AwaitingApproval => "awaiting_approval",
            Self::Integrating => "integrating",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }

    pub fn is_in_flight(&self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Running | Self::Verifying | Self::Integrating
        )
    }
}

impl FromStr for TaskStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "queued" => Ok(Self::Queued),
            "preparing" => Ok(Self::Preparing),
            "running" => Ok(Self::Running),
            "verifying" => Ok(Self::Verifying),
            "awaiting_approval" => Ok(Self::AwaitingApproval),
            "integrating" => Ok(Self::Integrating),
            "done" => Ok(Self::Done),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(format!("unknown task status: {other}")),
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub acceptance_criteria: Vec<String>,
    pub base_branch: String,
    pub worker: Option<String>,
    pub depends_on: Vec<String>,
    pub max_attempts: u32,
    pub timeout_secs: u64,
    pub require_approval: Option<bool>,
    pub holdout_checks: Vec<CheckSpec>,
    pub status: TaskStatus,
    pub branch_name: Option<String>,
    pub worktree_path: Option<PathBuf>,
    pub current_attempt: u32,
    pub last_feedback: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Running,
    Passed,
    Failed,
    Rejected,
}

impl AttemptStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Rejected => "rejected",
        }
    }
}

impl FromStr for AttemptStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "passed" => Ok(Self::Passed),
            "failed" => Ok(Self::Failed),
            "rejected" => Ok(Self::Rejected),
            other => Err(format!("unknown attempt status: {other}")),
        }
    }
}

impl fmt::Display for AttemptStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub id: i64,
    pub task_id: String,
    pub attempt_num: u32,
    pub worker_name: String,
    pub status: AttemptStatus,
    pub worker_exit_code: Option<i32>,
    pub log_path: Option<PathBuf>,
    pub verification: Option<VerificationReport>,
    pub summary: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckTier {
    Repo,
    Holdout,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub tier: CheckTier,
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    pub passed: bool,
    pub results: Vec<CheckResult>,
}

impl VerificationReport {
    pub fn format_feedback(&self, max_chars: usize) -> String {
        let mut out = String::new();
        for r in &self.results {
            if r.passed {
                continue;
            }
            let tier = match r.tier {
                CheckTier::Repo => "repo check",
                CheckTier::Holdout => "acceptance check",
            };
            out.push_str(&format!(
                "### Failed {tier}: `{}` (exit code: {:?})\n",
                r.name, r.exit_code
            ));
            // For holdout checks, share diagnostic failure output without revealing hidden check commands.
            if r.tier == CheckTier::Repo {
                out.push_str(&format!("Command: `{}`\n", r.command));
            }
            if !r.stdout.trim().is_empty() {
                out.push_str("Stdout:\n```\n");
                out.push_str(r.stdout.trim());
                out.push_str("\n```\n");
            }
            if !r.stderr.trim().is_empty() {
                out.push_str("Stderr:\n```\n");
                out.push_str(r.stderr.trim());
                out.push_str("\n```\n");
            }
            out.push('\n');
        }
        if out.len() > max_chars {
            let mut cut = max_chars;
            while !out.is_char_boundary(cut) && cut > 0 {
                cut -= 1;
            }
            out.truncate(cut);
            out.push_str("\n... [truncated]\n");
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FactoryEvent {
    pub id: i64,
    pub task_id: String,
    pub attempt_num: Option<u32>,
    pub event_type: String,
    pub message: String,
    pub metadata: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
}
