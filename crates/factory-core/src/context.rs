use std::path::{Path, PathBuf};

use crate::config::ContextSettings;
use crate::model::WorkItem;

/// The Context & Memory primitive: constructs a focused, deterministic prompt for a worker
/// from steering files, the task specification, acceptance criteria, and prior feedback.
///
/// Holdout checks and holdout directories are intentionally NEVER included here.
pub struct ContextAssembler {
    settings: ContextSettings,
    private_steering_path: Option<PathBuf>,
}

impl ContextAssembler {
    pub fn new(settings: ContextSettings) -> Self {
        Self {
            settings,
            private_steering_path: None,
        }
    }

    /// Configures an optional private steering file (e.g., `<data_dir>/repos/<key>/steering.md`)
    /// merged alongside repository steering files without adding files to the target repo.
    pub fn with_private_steering(mut self, path: PathBuf) -> Self {
        self.private_steering_path = Some(path);
        self
    }

    pub fn build_prompt(&self, worktree: &Path, task: &WorkItem, attempt_num: u32) -> String {
        let mut prompt = String::new();

        prompt.push_str("# Software Factory Task\n\n");
        prompt.push_str(&format!("- **Task ID:** `{}`\n", task.id));
        prompt.push_str(&format!("- **Title:** {}\n", task.title));
        prompt.push_str(&format!(
            "- **Attempt:** {} of {}\n",
            attempt_num, task.max_attempts
        ));
        prompt.push_str(&format!("- **Base branch:** `{}`\n\n", task.base_branch));

        // Steering / memory files present in the worktree
        let mut steering_sections = Vec::new();
        for rel in &self.settings.steering_files {
            let path = worktree.join(rel);
            if path.is_file()
                && let Ok(content) = std::fs::read_to_string(&path)
            {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    steering_sections.push((rel.clone(), trimmed.to_string()));
                }
            }
        }

        if let Some(private_path) = &self.private_steering_path
            && private_path.is_file()
            && let Ok(content) = std::fs::read_to_string(private_path)
        {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                steering_sections.push(("personal steering".to_string(), trimmed.to_string()));
            }
        }

        if !steering_sections.is_empty() {
            prompt.push_str("## Repository Guidelines\n\n");
            for (name, body) in steering_sections {
                prompt.push_str(&format!("### `{name}`\n\n{body}\n\n"));
            }
        }

        prompt.push_str("## Specification\n\n");
        if task.description.trim().is_empty() {
            prompt.push_str(&task.title);
            prompt.push_str("\n\n");
        } else {
            prompt.push_str(task.description.trim());
            prompt.push_str("\n\n");
        }

        if !task.acceptance_criteria.is_empty() {
            prompt.push_str("## Acceptance Criteria\n\n");
            for criterion in &task.acceptance_criteria {
                prompt.push_str(&format!("- {criterion}\n"));
            }
            prompt.push('\n');
        }

        if let Some(feedback) = &task.last_feedback {
            let trimmed = feedback.trim();
            if !trimmed.is_empty() {
                prompt.push_str("## Feedback from Previous Attempt\n\n");
                prompt.push_str(
                    "The previous attempt did not pass verification or review. Fix the issues below:\n\n",
                );
                if trimmed.len() > self.settings.max_feedback_chars {
                    let mut cut = self.settings.max_feedback_chars;
                    while !trimmed.is_char_boundary(cut) && cut > 0 {
                        cut -= 1;
                    }
                    prompt.push_str(&trimmed[..cut]);
                    prompt.push_str("\n... [truncated]\n\n");
                } else {
                    prompt.push_str(trimmed);
                    prompt.push_str("\n\n");
                }
            }
        }

        prompt.push_str("## Operating Instructions\n\n");
        prompt.push_str("1. Make all required code and test changes inside this workspace.\n");
        prompt.push_str("2. Run relevant local checks/tests to ensure your changes pass.\n");
        prompt.push_str("3. Leave the workspace in a clean, buildable state (commits are optional; the factory will commit staged/unstaged changes automatically if needed).\n");

        prompt
    }
}
