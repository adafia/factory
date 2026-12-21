use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{CheckSpec, FactoryConfig};
use crate::error::{FactoryError, Result};
use crate::model::{TaskStatus, WorkItem};

const MAX_TASK_ID_LEN: usize = 64;

/// Validates that a task ID is safe for filesystem paths (`.factory/worktrees/<id>`,
/// `.factory/logs/<id>`) and git branch names (`factory/<id>`).
///
/// Valid task IDs must be 1..=64 characters long, start with an ASCII lowercase
/// letter or digit (`a-z`, `0-9`), and contain only ASCII lowercase letters,
/// digits, `-`, or `_` (`[a-z0-9][a-z0-9_-]*`).
pub fn validate_task_id(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(FactoryError::InvalidTaskId(
            "task ID must not be empty; expected 1..=64 characters matching `[a-z0-9][a-z0-9_-]*`"
                .to_string(),
        ));
    }

    let char_count = id.chars().count();
    if char_count > MAX_TASK_ID_LEN {
        return Err(FactoryError::InvalidTaskId(format!(
            "task ID `{id}` is {char_count} characters long (maximum is {MAX_TASK_ID_LEN})"
        )));
    }

    let mut chars = id.chars();
    let first = chars.next().expect("checked non-empty");
    if !matches!(first, 'a'..='z' | '0'..='9') {
        return Err(FactoryError::InvalidTaskId(format!(
            "task ID `{id}` must start with an ASCII lowercase letter or digit (`a-z`, `0-9`), got {first:?}; expected `[a-z0-9][a-z0-9_-]*`"
        )));
    }

    for ch in chars {
        if !matches!(ch, 'a'..='z' | '0'..='9' | '-' | '_') {
            return Err(FactoryError::InvalidTaskId(format!(
                "task ID `{id}` contains invalid character {ch:?}; only ASCII lowercase letters, digits, `-`, and `_` are allowed (`[a-z0-9][a-z0-9_-]*`)"
            )));
        }
    }

    Ok(())
}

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

    pub fn try_into_work_item(self, cfg: &FactoryConfig) -> Result<WorkItem> {
        let now = Utc::now();
        let id = match self.id {
            Some(explicit) => {
                validate_task_id(&explicit)?;
                explicit
            }
            None => {
                let generated = slugify_id(&self.title);
                validate_task_id(&generated)?;
                generated
            }
        };

        Ok(WorkItem {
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
        })
    }

    /// Converts this spec into a `WorkItem`, panicking if an explicit task ID is invalid.
    ///
    /// Prefer [`WorkSpec::try_into_work_item`] to handle validation errors cleanly.
    pub fn into_work_item(self, cfg: &FactoryConfig) -> WorkItem {
        self.try_into_work_item(cfg)
            .expect("invalid task ID in WorkSpec::into_work_item")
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
    let id = if slug.is_empty() {
        format!("task-{short_uuid}")
    } else {
        format!("{slug}-{short_uuid}")
    };
    debug_assert!(validate_task_id(&id).is_ok());
    id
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

    #[test]
    fn validate_task_id_accepts_valid_ids() {
        let max_len = "a".repeat(MAX_TASK_ID_LEN);
        let valid_ids = [
            "add-doctor",
            "a",
            "0",
            "task_1-2",
            "0task_with-dashes_and_99",
            max_len.as_str(),
        ];

        for id in valid_ids {
            assert!(
                validate_task_id(id).is_ok(),
                "expected `{id}` to be a valid task ID"
            );
        }
    }

    #[test]
    fn validate_task_id_rejects_invalid_ids() {
        let too_long = "a".repeat(MAX_TASK_ID_LEN + 1);
        let invalid_ids = [
            "",
            too_long.as_str(),
            "../escape",
            "..",
            ".",
            "foo/bar",
            r"foo\bar",
            "foo..bar",
            "UpperCase",
            "mixedCase",
            "-leading",
            "_engine",
            "_leading",
            "has space",
            " leading",
            "trailing ",
            "tab\tid",
            "new\nline",
            "ref~1",
            "ref^2",
            "ref:name",
            "ref?name",
            "ref*name",
            "ref[0]",
            "ref@{0}",
            "name.lock",
            "café",
        ];

        for id in invalid_ids {
            let err = validate_task_id(id).expect_err(&format!(
                "expected `{id}` to be rejected as an invalid task ID"
            ));
            assert!(
                matches!(err, FactoryError::InvalidTaskId(_)),
                "expected InvalidTaskId for `{id}`, got {err:?}"
            );
        }
    }

    #[test]
    fn slugify_id_always_produces_valid_task_ids() {
        let long_title = "A Very Long Title ".repeat(10);
        let titles = [
            "Add health endpoint",
            "",
            "   ",
            "---",
            "___engine___",
            "../escape/path",
            "UPPER CASE & Symbols!!!",
            "🚀🔥日本語",
            long_title.as_str(),
        ];

        for title in titles {
            let generated = slugify_id(title);
            assert!(
                validate_task_id(&generated).is_ok(),
                "slugify_id({title:?}) produced invalid task ID `{generated}`"
            );
        }
    }

    #[test]
    fn try_into_work_item_validates_explicit_id_and_generates_valid_default() {
        let cfg = FactoryConfig::default();

        let valid_spec = WorkSpec {
            id: Some("task_1-2".to_string()),
            title: "Valid task".to_string(),
            description: String::new(),
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: None,
            timeout_secs: None,
            require_approval: None,
            holdout_checks: vec![],
        };
        let item = valid_spec.try_into_work_item(&cfg).unwrap();
        assert_eq!(item.id, "task_1-2");

        let generated_spec = WorkSpec {
            id: None,
            title: "!!! Non-ASCII 🚀".to_string(),
            description: String::new(),
            acceptance_criteria: vec![],
            base_branch: None,
            worker: None,
            depends_on: vec![],
            max_attempts: None,
            timeout_secs: None,
            require_approval: None,
            holdout_checks: vec![],
        };
        let generated_item = generated_spec.try_into_work_item(&cfg).unwrap();
        assert!(validate_task_id(&generated_item.id).is_ok());

        for bad_id in ["", "   ", "../escape", "_engine", "UpperCase", "-leading"] {
            let bad_spec = WorkSpec {
                id: Some(bad_id.to_string()),
                title: "Bad task".to_string(),
                description: String::new(),
                acceptance_criteria: vec![],
                base_branch: None,
                worker: None,
                depends_on: vec![],
                max_attempts: None,
                timeout_secs: None,
                require_approval: None,
                holdout_checks: vec![],
            };
            let err = bad_spec
                .try_into_work_item(&cfg)
                .expect_err(&format!("expected `{bad_id}` to fail try_into_work_item"));
            assert!(matches!(err, FactoryError::InvalidTaskId(_)));
        }
    }
}
