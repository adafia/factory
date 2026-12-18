use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{CheckSpec, FactoryConfig};
use crate::error::{FactoryError, Result};
use crate::model::{TaskStatus, WorkItem};

/// Parsed task specification (the Intent primitive).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkSpec {
    pub id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub base_branch: Option<String>,
    #[serde(default)]
    pub worker: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub require_approval: Option<bool>,
    #[serde(default)]
    pub holdout_checks: Vec<CheckSpec>,
}

#[derive(Debug, Deserialize)]
struct SpecFrontmatter {
    #[serde(default)]
    id: Option<String>,
    title: String,
    #[serde(default)]
    acceptance_criteria: Vec<String>,
    #[serde(default)]
    base_branch: Option<String>,
    #[serde(default)]
    worker: Option<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    max_attempts: Option<u32>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    require_approval: Option<bool>,
    #[serde(default)]
    holdout_checks: Vec<CheckSpec>,
}

impl WorkSpec {
    /// Load a spec from a `.md` (with `+++` TOML frontmatter) or `.toml` file.
    pub fn from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            let spec: Self = toml::from_str(&raw)?;
            return Ok(spec);
        }
        Self::parse_markdown(&raw)
    }

    pub fn parse_markdown(input: &str) -> Result<Self> {
        let trimmed = input.trim_start();
        if let Some(rest) = trimmed.strip_prefix("+++") {
            let rest = rest.trim_start_matches(['\r', '\n']);
            let end_idx = rest.find("\n+++").ok_or_else(|| {
                FactoryError::SpecParse(
                    "unterminated TOML frontmatter (expected closing `+++`)".to_string(),
                )
            })?;
            let fm_str = &rest[..end_idx];
            let body = rest[end_idx + 4..].trim().to_string();
            let fm: SpecFrontmatter = toml::from_str(fm_str)?;
            return Ok(Self {
                id: fm.id,
                title: fm.title,
                description: body,
                acceptance_criteria: fm.acceptance_criteria,
                base_branch: fm.base_branch,
                worker: fm.worker,
                depends_on: fm.depends_on,
                max_attempts: fm.max_attempts,
                timeout_secs: fm.timeout_secs,
                require_approval: fm.require_approval,
                holdout_checks: fm.holdout_checks,
            });
        }

        // Plain markdown fallback: first `# Title` line becomes title, rest is description
        let mut lines = trimmed.lines();
        let first = lines
            .next()
            .ok_or_else(|| FactoryError::SpecParse("empty spec file".to_string()))?;
        let title = first.trim_start_matches('#').trim().to_string();
        if title.is_empty() {
            return Err(FactoryError::SpecParse(
                "spec must start with `+++` TOML frontmatter or a `# Title` heading".to_string(),
            ));
        }
        let description = lines.collect::<Vec<_>>().join("\n").trim().to_string();
        Ok(Self {
            id: None,
            title,
            description,
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: None,
            timeout_secs: None,
            require_approval: None,
            holdout_checks: vec![],
        })
    }

    pub fn into_work_item(self, cfg: &FactoryConfig) -> WorkItem {
        let now = Utc::now();
        let id = self
            .id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| slugify_id(&self.title));

        WorkItem {
            id,
            title: self.title,
            description: self.description,
            acceptance_criteria: self.acceptance_criteria,
            base_branch: self
                .base_branch
                .unwrap_or_else(|| cfg.factory.base_branch.clone()),
            worker: self.worker,
            depends_on: self.depends_on,
            max_attempts: self
                .max_attempts
                .unwrap_or(cfg.factory.default_max_attempts),
            timeout_secs: self
                .timeout_secs
                .unwrap_or(cfg.factory.default_timeout_secs),
            require_approval: self.require_approval,
            holdout_checks: self.holdout_checks,
            status: TaskStatus::Queued,
            branch_name: None,
            worktree_path: None,
            current_attempt: 0,
            last_feedback: None,
            created_at: now,
            updated_at: now,
        }
    }
}

fn slugify_id(title: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 28 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    let short_uuid = &Uuid::new_v4().to_string()[..6];
    if slug.is_empty() {
        format!("task-{short_uuid}")
    } else {
        format!("{slug}-{short_uuid}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_toml_frontmatter_markdown() {
        let md = r#"+++
id = "health-check"
title = "Add health endpoint"
depends_on = ["router"]
acceptance_criteria = ["GET /health returns 200"]
+++

Implement a lightweight health endpoint.
"#;
        let spec = WorkSpec::parse_markdown(md).unwrap();
        assert_eq!(spec.id.as_deref(), Some("health-check"));
        assert_eq!(spec.title, "Add health endpoint");
        assert_eq!(spec.depends_on, vec!["router"]);
        assert_eq!(spec.acceptance_criteria, vec!["GET /health returns 200"]);
        assert_eq!(spec.description, "Implement a lightweight health endpoint.");
    }

    #[test]
    fn parses_plain_markdown() {
        let md = "# Fix bug\n\nHandle empty input cleanly.\n";
        let spec = WorkSpec::parse_markdown(md).unwrap();
        assert_eq!(spec.title, "Fix bug");
        assert_eq!(spec.description, "Handle empty input cleanly.");
    }
}
