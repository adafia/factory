use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::{CheckSpec, FactoryConfig, HoldoutOverlay};
use crate::detect::detect_project_stacks;
use crate::engine::{FactoryEngine, validate_dependency_graph};
use crate::error::{FactoryError, Result};
use crate::model::{TaskStatus, WorkItem};
use crate::paths::resolve_repo_paths;
use crate::spec::{WorkSpec, validate_task_id};
use crate::verifier::validate_relative_overlay_path;
use crate::worker::{CliWorker, Worker, WorkerRequest};

const MAX_MANIFEST_CHARS: usize = 4_000;
const MAX_TREE_ENTRIES: usize = 80;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClarifyingQuestion {
    pub question: String,
    #[serde(default)]
    pub default_answer: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TriageResult {
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub questions: Vec<ClarifyingQuestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QaAnswer {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneratedHoldoutFile {
    /// Relative filename stored under `<holdout_dir>/<task_id>/<filename>`.
    pub filename: String,
    /// Optional relative path inside the worktree where this file is temporarily mounted
    /// during Tier 2 verification (e.g. `tests/__holdout__/feature.test.ts`).
    #[serde(default)]
    pub mount_to: Option<String>,
    #[serde(default)]
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneratedHoldoutCheck {
    pub name: String,
    pub command: String,
    #[serde(default = "default_holdout_timeout")]
    pub timeout_secs: u64,
}

fn default_holdout_timeout() -> u64 {
    300
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntakeTaskDraft {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub holdout_files: Vec<GeneratedHoldoutFile>,
    #[serde(default)]
    pub holdout_checks: Vec<GeneratedHoldoutCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntakePlan {
    #[serde(default)]
    pub summary: String,
    pub tasks: Vec<IntakeTaskDraft>,
}

#[derive(Debug, Clone)]
pub struct CommittedIntake {
    pub items: Vec<WorkItem>,
    pub holdout_files: Vec<PathBuf>,
    pub spec_files: Vec<PathBuf>,
}

/// Builds a compact, deterministic snapshot of the repository's tech stack, manifests,
/// directory layout, steering files, and existing task IDs for the intake agent.
pub fn collect_repo_snapshot(
    repo_root: &Path,
    config: &FactoryConfig,
    existing_task_ids: &[String],
    private_steering: Option<&Path>,
) -> String {
    let mut out = String::new();

    let stacks = detect_project_stacks(repo_root);
    out.push_str("## Detected Stacks\n");
    if stacks.is_empty() {
        out.push_str("- None detected (greenfield or custom repository)\n");
    } else {
        for s in &stacks {
            out.push_str(&format!("- {}\n", s.name));
        }
    }
    out.push('\n');

    out.push_str("## Configured Repo Verification Checks\n");
    if config.verification.checks.is_empty() {
        out.push_str("- None configured yet\n");
    } else {
        for c in &config.verification.checks {
            out.push_str(&format!("- `{}`: `{}`\n", c.name, c.command));
        }
    }
    out.push('\n');

    out.push_str("## Existing Task IDs in Queue/History\n");
    if existing_task_ids.is_empty() {
        out.push_str("- None\n");
    } else {
        for id in existing_task_ids {
            out.push_str(&format!("- `{id}`\n"));
        }
    }
    out.push('\n');

    let mut tree_entries = Vec::new();
    collect_shallow_tree(repo_root, repo_root, 0, 2, &mut tree_entries);
    out.push_str("## Repository Layout (depth <= 2)\n");
    if tree_entries.is_empty() {
        out.push_str("- (empty)\n");
    } else {
        for entry in tree_entries {
            out.push_str(&format!("- {entry}\n"));
        }
    }
    out.push('\n');

    for manifest in ["package.json", "Cargo.toml", "go.mod", "pyproject.toml"] {
        let p = repo_root.join(manifest);
        if p.is_file()
            && let Ok(content) = std::fs::read_to_string(&p)
        {
            out.push_str(&format!("## Manifest: `{manifest}`\n```\n"));
            out.push_str(truncate_str(content.trim(), MAX_MANIFEST_CHARS));
            out.push_str("\n```\n\n");
        }
    }

    for rel in &config.context.steering_files {
        let p = repo_root.join(rel);
        if p.is_file()
            && let Ok(content) = std::fs::read_to_string(&p)
        {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                out.push_str(&format!("## Steering: `{rel}`\n"));
                out.push_str(truncate_str(trimmed, MAX_MANIFEST_CHARS));
                out.push_str("\n\n");
            }
        }
    }

    if let Some(ps) = private_steering
        && ps.is_file()
        && let Ok(content) = std::fs::read_to_string(ps)
    {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            out.push_str("## Personal Steering\n");
            out.push_str(truncate_str(trimmed, MAX_MANIFEST_CHARS));
            out.push_str("\n\n");
        }
    }

    out
}

fn collect_shallow_tree(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<String>,
) {
    if depth > max_depth || out.len() >= MAX_TREE_ENTRIES {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();

    for path in entries {
        if out.len() >= MAX_TREE_ENTRIES {
            break;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if matches!(
            name.as_str(),
            ".git" | ".factory" | "target" | "node_modules" | "dist" | ".idea" | ".venv"
        ) {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if path.is_dir() {
            out.push(format!("{rel}/"));
            collect_shallow_tree(root, &path, depth + 1, max_depth, out);
        } else {
            out.push(rel);
        }
    }
}

fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut cut = max_bytes;
    while !s.is_char_boundary(cut) && cut > 0 {
        cut -= 1;
    }
    &s[..cut]
}

/// Stage 1 of `factory intake`: inspects the repo and user story, returning 0..N concise
/// clarifying questions for genuine ambiguities that cannot be inferred from the codebase.
pub async fn analyze_story(
    engine: &FactoryEngine,
    story: &str,
    worker_override: Option<&str>,
) -> Result<TriageResult> {
    let existing_ids: Vec<String> = engine.list_tasks()?.into_iter().map(|t| t.id).collect();
    let private_steering = resolve_repo_paths(engine.repo_root())
        .ok()
        .map(|p| p.private_steering_path());
    let snapshot = collect_repo_snapshot(
        engine.repo_root(),
        engine.config(),
        &existing_ids,
        private_steering.as_deref(),
    );

    let prompt = format!(
        r#"You are the Software Factory Intake Analyst.
Read the repository context and the raw user story below. Do NOT edit any files in the repository.

Identify ONLY critical ambiguities, missing edge-case decisions, or scope choices that cannot be reliably inferred from the codebase. If the user story is already clear enough to implement and test, return an empty `questions` array. Ask at most 5 concise questions.

Return ONLY valid JSON matching this exact schema (no commentary outside JSON):
{{
  "summary": "One-sentence summary of the user story",
  "questions": [
    {{
      "question": "Clear, concise question for the developer",
      "default_answer": "Sensible default if the developer presses Enter",
      "reason": "Why this choice affects implementation or tests"
    }}
  ]
}}

{snapshot}
## Raw User Story
{story}
"#
    );

    let (raw, log_file) =
        run_intake_worker(engine, "triage", &prompt, worker_override, None).await?;
    let json_str = extract_json_with_diagnostics(&raw).map_err(|parse_err| {
        FactoryError::SpecParse(format!(
            "intake triage worker did not return valid JSON ({parse_err}).\nFull worker log: {}\nOutput preview ({} bytes total):\n{}",
            log_file.display(),
            raw.len(),
            truncate_str(&raw, 1200)
        ))
    })?;
    let result: TriageResult = serde_json::from_str(&json_str).map_err(|e| {
        FactoryError::SpecParse(format!(
            "failed to deserialize intake triage JSON: {e}\nFull worker log: {}\nExtracted JSON preview ({} bytes total):\n{}",
            log_file.display(),
            json_str.len(),
            truncate_str(&json_str, 1200)
        ))
    })?;
    Ok(result)
}

/// Stage 2 of `factory intake`: synthesizes structured tasks (with acceptance criteria and
/// native holdout verification tests) from the user story, Q&A answers, and optional feedback.
pub async fn synthesize_plan(
    engine: &FactoryEngine,
    story: &str,
    answers: &[QaAnswer],
    revision_feedback: Option<&str>,
    worker_override: Option<&str>,
) -> Result<IntakePlan> {
    let existing_tasks = engine.list_tasks()?;
    let existing_ids: Vec<String> = existing_tasks.iter().map(|t| t.id.clone()).collect();
    let private_steering = resolve_repo_paths(engine.repo_root())
        .ok()
        .map(|p| p.private_steering_path());
    let snapshot = collect_repo_snapshot(
        engine.repo_root(),
        engine.config(),
        &existing_ids,
        private_steering.as_deref(),
    );

    let mut qa_section = String::new();
    if !answers.is_empty() {
        qa_section.push_str("## Clarifying Q&A\n");
        for qa in answers {
            qa_section.push_str(&format!(
                "- **Q:** {}\n  **A:** {}\n",
                qa.question, qa.answer
            ));
        }
        qa_section.push('\n');
    }

    let mut feedback_section = String::new();
    if let Some(fb) = revision_feedback
        && !fb.trim().is_empty()
    {
        feedback_section.push_str("## Developer Revision Feedback\n");
        feedback_section.push_str(fb.trim());
        feedback_section.push_str("\n\n");
    }

    let staging_dir = engine
        .config()
        .cache_dir(engine.repo_root())
        .join("intake-staging")
        .join(&Uuid::new_v4().to_string()[..8]);
    std::fs::create_dir_all(&staging_dir)?;
    let _staging_guard = StagingDirGuard(staging_dir.clone());
    let staging_dir_display = staging_dir.display();

    let prompt = format!(
        r#"You are the Software Factory Spec & Holdout Test Architect.
Read the repository context, raw user story, and Q&A below. Do NOT edit any files in the repository.

Produce a clean, actionable implementation plan consisting of 1 or more tasks (split into a dependency DAG only if the story is clearly multi-stage) AND independent hidden holdout tests using the codebase's established test/verification stack (e.g. Vitest, Jest, Playwright, cargo test, pytest, go test, or portable shell checks).

Rules:
- Each task `id` MUST match `^[a-z0-9][a-z0-9_-]{{0,63}}$` and must NOT collide with existing task IDs.
- Each task `title` MUST follow Conventional Commits (e.g. `feat(auth): add password reset flow`).
- Every task must include concrete, testable `acceptance_criteria`.
- Generate `holdout_files` containing real, self-contained behavioral tests that verify the acceptance criteria independently of the worker:
  - For native test runners (Vitest, Jest, Playwright, pytest, etc.) AND any verification scripts that import workspace/project packages (e.g. Node `.mjs`/`.cjs`/`.js`/`.ts` scripts importing workspace packages), ALWAYS set `mount_to` to a clean non-conflicting path inside the worktree (e.g. `tests/__holdout__/feature.holdout.test.ts` or `tests/__holdout__/verify-esm.mjs`), and invoke that mounted path in `holdout_checks[].command`. The verifier temporarily mounts the file during Tier 2 verification and deletes it immediately afterward.
  - Only omit `mount_to` (referencing `$FACTORY_HOLDOUT_DIR/<task-id>/<filename>` in `holdout_checks[].command`) for standalone shell/CLI scripts or auxiliary data fixtures.
  - PREFERRED for holdout file content (avoids JSON string-escaping bugs with regexes/backslashes): write each holdout file directly to `{staging_dir_display}/<task-id>/<filename>` (also exposed via `$FACTORY_INTAKE_STAGING_DIR`) and omit `"content"` in the JSON. If you do not have filesystem write tools, include `"content"` inline in the JSON and properly double-escape backslashes (`\\`, `\\(`, `\\.`, `\\d`).

Return ONLY valid JSON matching this exact schema (no commentary outside JSON):
{{
  "summary": "High-level summary of the plan",
  "tasks": [
    {{
      "id": "kebab-case-id",
      "title": "feat: concise conventional commit title",
      "description": "Detailed Markdown specification for the coding worker",
      "acceptance_criteria": [
        "Concrete testable criterion 1",
        "Concrete testable criterion 2"
      ],
      "depends_on": [],
      "holdout_files": [
        {{
          "filename": "acceptance.test.ts",
          "mount_to": "tests/__holdout__/acceptance.test.ts",
          "content": "omit if written to $FACTORY_INTAKE_STAGING_DIR/<task-id>/<filename>"
        }}
      ],
      "holdout_checks": [
        {{
          "name": "acceptance-tests",
          "command": "npm test -- tests/__holdout__/acceptance.test.ts",
          "timeout_secs": 180
        }}
      ]
    }}
  ]
}}

{snapshot}
## Raw User Story
{story}

{qa_section}{feedback_section}"#
    );

    let (raw, log_file) = run_intake_worker(
        engine,
        "synthesize",
        &prompt,
        worker_override,
        Some(&staging_dir),
    )
    .await?;
    let json_str = extract_json_with_diagnostics(&raw).map_err(|parse_err| {
        FactoryError::SpecParse(format!(
            "intake synthesis worker did not return valid JSON ({parse_err}).\nFull worker log: {}\nOutput preview ({} bytes total):\n{}",
            log_file.display(),
            raw.len(),
            truncate_str(&raw, 1200)
        ))
    })?;
    let mut plan: IntakePlan = serde_json::from_str(&json_str).map_err(|e| {
        FactoryError::SpecParse(format!(
            "failed to deserialize intake plan JSON: {e}\nFull worker log: {}\nExtracted JSON preview ({} bytes total):\n{}",
            log_file.display(),
            json_str.len(),
            truncate_str(&json_str, 1200)
        ))
    })?;

    hydrate_staged_holdout_files(&mut plan, &staging_dir)?;
    validate_intake_plan(&plan, &existing_tasks)?;
    Ok(plan)
}

struct StagingDirGuard(PathBuf);

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn hydrate_staged_holdout_files(plan: &mut IntakePlan, staging_dir: &Path) -> Result<()> {
    for task in &mut plan.tasks {
        validate_task_id(&task.id)?;
        for hf in &mut task.holdout_files {
            validate_relative_overlay_path(&hf.filename, "holdout filename")
                .map_err(FactoryError::SpecParse)?;
            let staged_path = staging_dir.join(&task.id).join(&hf.filename);
            if staged_path.is_file() {
                hf.content = std::fs::read_to_string(&staged_path)?;
            } else if hf.content.is_empty() {
                return Err(FactoryError::SpecParse(format!(
                    "holdout file `{}` for task `{}` has empty `content` and was not staged at `{}`",
                    hf.filename,
                    task.id,
                    staged_path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Validates task IDs, overlay paths, dependencies, and DAG acyclicity for a synthesized plan.
pub fn validate_intake_plan(plan: &IntakePlan, existing_tasks: &[WorkItem]) -> Result<()> {
    if plan.tasks.is_empty() {
        return Err(FactoryError::SpecParse(
            "intake plan produced zero tasks".to_string(),
        ));
    }

    let existing_ids: HashSet<&str> = existing_tasks.iter().map(|t| t.id.as_str()).collect();
    let mut draft_ids: HashSet<&str> = HashSet::new();

    for task in &plan.tasks {
        validate_task_id(&task.id)?;
        if existing_ids.contains(task.id.as_str()) {
            return Err(FactoryError::SpecParse(format!(
                "intake task ID `{}` already exists in the factory store",
                task.id
            )));
        }
        if !draft_ids.insert(task.id.as_str()) {
            return Err(FactoryError::SpecParse(format!(
                "duplicate task ID `{}` in intake plan",
                task.id
            )));
        }
        if task.title.trim().is_empty() {
            return Err(FactoryError::SpecParse(format!(
                "intake task `{}` has an empty title",
                task.id
            )));
        }
        for hf in &task.holdout_files {
            validate_relative_overlay_path(&hf.filename, "holdout filename")
                .map_err(FactoryError::SpecParse)?;
            if let Some(mount_to) = &hf.mount_to {
                validate_relative_overlay_path(mount_to, "holdout mount_to")
                    .map_err(FactoryError::SpecParse)?;
            }
        }
    }

    // Validate dependencies exist in either existing tasks or this plan, and check for cycles
    let mut combined: Vec<WorkItem> = existing_tasks.to_vec();
    let now = chrono::Utc::now();
    for task in &plan.tasks {
        for dep in &task.depends_on {
            validate_task_id(dep)?;
            if dep == &task.id {
                return Err(FactoryError::InvalidDependency(format!(
                    "intake task `{}` cannot depend on itself",
                    task.id
                )));
            }
            if !existing_ids.contains(dep.as_str()) && !draft_ids.contains(dep.as_str()) {
                return Err(FactoryError::InvalidDependency(format!(
                    "intake task `{}` depends on unknown task `{dep}`",
                    task.id
                )));
            }
        }
        combined.push(WorkItem {
            id: task.id.clone(),
            title: task.title.clone(),
            description: task.description.clone(),
            acceptance_criteria: task.acceptance_criteria.clone(),
            base_branch: "main".to_string(),
            worker: None,
            depends_on: task.depends_on.clone(),
            max_attempts: 1,
            timeout_secs: 60,
            require_approval: None,
            holdout_checks: vec![],
            status: TaskStatus::Queued,
            branch_name: None,
            worktree_path: None,
            current_attempt: 0,
            last_feedback: None,
            created_at: now,
            updated_at: now,
        });
    }
    validate_dependency_graph(&combined)?;
    Ok(())
}

/// Materializes an approved `IntakePlan`: writes hidden holdout files to `<holdout_dir>/<id>/`,
/// writes private spec records to `<data_dir>/repos/<key>/specs/<id>.md`, and enqueues every
/// task in topological order into SQLite.
pub fn commit_intake_plan(
    engine: &FactoryEngine,
    plan: &IntakePlan,
    worker_override: Option<&str>,
    auto_approve: bool,
) -> Result<CommittedIntake> {
    let existing_tasks = engine.list_tasks()?;
    validate_intake_plan(plan, &existing_tasks)?;

    let ordered = topological_order(&plan.tasks)?;
    let holdout_root = engine.config().holdout_dir(engine.repo_root());
    let specs_dir = resolve_repo_paths(engine.repo_root())
        .map(|p| p.default_specs_dir())
        .unwrap_or_else(|_| engine.config().state_dir(engine.repo_root()).join("specs"));

    let mut written_holdouts = Vec::new();
    let mut written_specs = Vec::new();
    let mut enqueued_items = Vec::new();

    for draft in ordered {
        let mut overlays = Vec::new();
        for hf in &draft.holdout_files {
            let rel_source = format!("{}/{}", draft.id, hf.filename);
            let full_path = holdout_root.join(&draft.id).join(&hf.filename);
            if let Some(parent) = full_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&full_path, &hf.content)?;
            written_holdouts.push(full_path);

            if let Some(target) = &hf.mount_to {
                overlays.push(HoldoutOverlay {
                    source: rel_source,
                    target: target.clone(),
                });
            }
        }

        let holdout_checks: Vec<CheckSpec> = draft
            .holdout_checks
            .iter()
            .map(|c| CheckSpec {
                name: c.name.clone(),
                command: c.command.clone(),
                timeout_secs: c.timeout_secs,
                overlay_files: overlays.clone(),
            })
            .collect();

        let spec = WorkSpec {
            id: Some(draft.id.clone()),
            title: draft.title.clone(),
            description: draft.description.clone(),
            acceptance_criteria: draft.acceptance_criteria.clone(),
            base_branch: None,
            worker: worker_override.map(String::from),
            depends_on: draft.depends_on.clone(),
            max_attempts: None,
            timeout_secs: None,
            require_approval: if auto_approve { Some(false) } else { None },
            holdout_checks,
        };

        // Save a readable YAML-frontmatter spec record in the private specs dir (zero repo files!)
        std::fs::create_dir_all(&specs_dir)?;
        let spec_path = specs_dir.join(format!("{}.md", draft.id));
        if let Ok(rendered) = render_spec_markdown(&spec) {
            std::fs::write(&spec_path, rendered)?;
            written_specs.push(spec_path);
        }

        let item = engine.enqueue(spec)?;
        enqueued_items.push(item);
    }

    Ok(CommittedIntake {
        items: enqueued_items,
        holdout_files: written_holdouts,
        spec_files: written_specs,
    })
}

fn topological_order(tasks: &[IntakeTaskDraft]) -> Result<Vec<&IntakeTaskDraft>> {
    let by_id: HashMap<&str, &IntakeTaskDraft> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut visited = HashSet::new();
    let mut out = Vec::with_capacity(tasks.len());

    fn visit<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a IntakeTaskDraft>,
        visited: &mut HashSet<&'a str>,
        out: &mut Vec<&'a IntakeTaskDraft>,
    ) {
        if !visited.insert(id) {
            return;
        }
        if let Some(task) = by_id.get(id) {
            for dep in &task.depends_on {
                if by_id.contains_key(dep.as_str()) {
                    visit(dep.as_str(), by_id, visited, out);
                }
            }
            out.push(task);
        }
    }

    for task in tasks {
        visit(task.id.as_str(), &by_id, &mut visited, &mut out);
    }
    Ok(out)
}

fn render_spec_markdown(spec: &WorkSpec) -> Result<String> {
    #[derive(Serialize)]
    struct Frontmatter<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: &'a Option<String>,
        title: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        depends_on: &'a Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        acceptance_criteria: &'a Vec<String>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        holdout_checks: &'a Vec<CheckSpec>,
    }
    let fm = Frontmatter {
        id: &spec.id,
        title: &spec.title,
        depends_on: &spec.depends_on,
        acceptance_criteria: &spec.acceptance_criteria,
        holdout_checks: &spec.holdout_checks,
    };
    let yaml = serde_yaml_ng::to_string(&fm)?;
    Ok(format!("---\n{yaml}---\n\n{}\n", spec.description.trim()))
}

async fn run_intake_worker(
    engine: &FactoryEngine,
    stage: &str,
    prompt: &str,
    worker_override: Option<&str>,
    staging_dir: Option<&Path>,
) -> Result<(String, PathBuf)> {
    let (worker_name, mut profile) = engine.config().resolve_worker_profile(worker_override)?;
    profile
        .env
        .insert("FACTORY_INTAKE_STAGE".to_string(), stage.to_string());
    if let Some(dir) = staging_dir {
        profile.env.insert(
            "FACTORY_INTAKE_STAGING_DIR".to_string(),
            dir.display().to_string(),
        );
    }
    let worker = CliWorker::new(worker_name, profile);

    let run_id = &Uuid::new_v4().to_string()[..8];
    let intake_logs = engine.config().logs_dir(engine.repo_root()).join("_intake");
    let prompt_file = intake_logs.join(format!("{stage}-{run_id}.prompt.md"));
    let log_file = intake_logs.join(format!("{stage}-{run_id}.log"));
    let log_file_path = log_file.clone();

    let now = chrono::Utc::now();
    let dummy_task = WorkItem {
        id: format!("intake-{stage}"),
        title: format!("Intake {stage}"),
        description: String::new(),
        acceptance_criteria: vec![],
        base_branch: engine.config().factory.base_branch.clone(),
        worker: worker_override.map(String::from),
        depends_on: vec![],
        max_attempts: 1,
        timeout_secs: engine.config().factory.default_timeout_secs,
        require_approval: None,
        holdout_checks: vec![],
        status: TaskStatus::Running,
        branch_name: None,
        worktree_path: None,
        current_attempt: 1,
        last_feedback: None,
        created_at: now,
        updated_at: now,
    };

    let req = WorkerRequest {
        task: dummy_task,
        attempt_num: 1,
        workdir: engine.repo_root().to_path_buf(),
        prompt: prompt.to_string(),
        prompt_file,
        log_file,
        timeout: Duration::from_secs(engine.config().factory.default_timeout_secs),
    };

    let outcome = worker.execute(&req).await?;
    if !outcome.success {
        return Err(FactoryError::Worker(format!(
            "intake `{stage}` worker exited with {:?}: {}\nFull worker log: {}",
            outcome.exit_code,
            outcome.stderr.trim(),
            log_file_path.display()
        )));
    }
    Ok((outcome.stdout, log_file_path))
}

/// Repairs illegal backslash escape sequences inside JSON string literals (such as unescaped
/// regex literals `\(`, `\)`, `\.`, `\d`, `\s` or Windows paths like `C:\users\dev`) while
/// leaving all valid RFC 8259 escapes (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, `\uXXXX`)
/// completely untouched.
pub fn repair_invalid_json_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut chars = input.chars().peekable();
    let mut in_string = false;

    while let Some(ch) = chars.next() {
        if !in_string {
            if ch == '"' {
                in_string = true;
            }
            out.push(ch);
            continue;
        }

        match ch {
            '"' => {
                in_string = false;
                out.push(ch);
            }
            '\\' => match chars.peek().copied() {
                Some(next @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')) => {
                    chars.next();
                    out.push('\\');
                    out.push(next);
                }
                Some('u') => {
                    chars.next();
                    let mut lookahead = chars.clone();
                    let is_valid_unicode = (0..4)
                        .all(|_| matches!(lookahead.next(), Some(c) if c.is_ascii_hexdigit()));
                    if is_valid_unicode {
                        out.push_str("\\u");
                    } else {
                        out.push_str("\\\\u");
                    }
                }
                Some(other) => {
                    chars.next();
                    out.push_str("\\\\");
                    out.push(other);
                }
                None => {
                    out.push('\\');
                }
            },
            _ => out.push(ch),
        }
    }

    out
}

/// Extracts a valid JSON document from raw LLM/worker stdout (handling raw JSON, fenced code
/// blocks, or JSON surrounded by commentary), with a deterministic fallback that repairs illegal
/// backslash escapes inside string literals. Returns the exact `serde_json` diagnostic error if
/// all extraction and repair attempts fail.
pub fn extract_json_with_diagnostics(raw: &str) -> std::result::Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("worker produced empty output".to_string());
    }

    let mut candidates: Vec<&str> = Vec::new();
    fn push_unique<'a>(candidates: &mut Vec<&'a str>, cand: &'a str) {
        if !cand.is_empty() && !candidates.contains(&cand) {
            candidates.push(cand);
        }
    }

    push_unique(&mut candidates, trimmed);

    // Collect fenced code blocks (```json ... ``` or ``` ... ```)
    let mut rest = trimmed;
    while let Some(start) = rest.find("```") {
        let after_ticks = &rest[start + 3..];
        let body_start = after_ticks.find('\n').map(|i| i + 1).unwrap_or(0);
        let body = &after_ticks[body_start..];
        if let Some(end) = body.find("```") {
            push_unique(&mut candidates, body[..end].trim());
            rest = &body[end + 3..];
        } else {
            break;
        }
    }

    // Collect outermost `{ ... }` slice
    if let (Some(first), Some(last)) = (trimmed.find('{'), trimmed.rfind('}'))
        && last > first
    {
        push_unique(&mut candidates, &trimmed[first..=last]);
    }

    // Pass 1: strict RFC 8259 JSON parsing
    let mut first_error: Option<String> = None;
    let mut json_like_error: Option<String> = None;
    for &candidate in &candidates {
        match serde_json::from_str::<serde_json::Value>(candidate) {
            Ok(_) => return Ok(candidate.to_string()),
            Err(err) => {
                let msg = err.to_string();
                if json_like_error.is_none()
                    && (candidate.starts_with('{') || candidate.starts_with('['))
                {
                    json_like_error = Some(msg.clone());
                }
                if first_error.is_none() {
                    first_error = Some(msg);
                }
            }
        }
    }

    // Pass 2: targeted repair of illegal backslash escapes inside JSON strings
    for &candidate in &candidates {
        let repaired = repair_invalid_json_escapes(candidate);
        if repaired != candidate && serde_json::from_str::<serde_json::Value>(&repaired).is_ok() {
            return Ok(repaired);
        }
    }

    Err(json_like_error
        .or(first_error)
        .unwrap_or_else(|| "no JSON object found in worker output".to_string()))
}

/// Extracts a JSON object from raw LLM/worker stdout (handles raw JSON, ```json fenced blocks,
/// or JSON surrounded by brief commentary, plus automatic repair of invalid string escapes).
pub fn extract_json_block(raw: &str) -> Option<String> {
    extract_json_with_diagnostics(raw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_raw_fenced_and_mixed_output() {
        assert_eq!(
            extract_json_block(r#"{"summary":"ok","questions":[]}"#).as_deref(),
            Some(r#"{"summary":"ok","questions":[]}"#)
        );

        let fenced =
            "Here is the plan:\n```json\n{\"summary\": \"ok\", \"questions\": []}\n```\nDone!";
        assert_eq!(
            extract_json_block(fenced).as_deref(),
            Some(r#"{"summary": "ok", "questions": []}"#)
        );

        let prose = "Sure! {\"summary\": \"wrapped\", \"questions\": []} Hope this helps.";
        assert_eq!(
            extract_json_block(prose).as_deref(),
            Some(r#"{"summary": "wrapped", "questions": []}"#)
        );
    }

    #[test]
    fn repairs_invalid_regex_and_path_escapes_in_json_strings() {
        let broken = r#"{"content":"expect(screen.getByText(/Captured Errors \(0\)/)).toBeTruthy();\nexpect(screen.getByText(/grace@trellis\.internal/)).toBeTruthy();\nconst re = /\d+\s+\w+/;\nconst win = 'C:\users\dev';\nconst ok = '\u0041 \\(already\\)';"}"#;
        assert!(serde_json::from_str::<serde_json::Value>(broken).is_err());

        let extracted = extract_json_with_diagnostics(broken).expect("should repair escapes");
        let parsed: serde_json::Value = serde_json::from_str(&extracted).unwrap();
        let content = parsed["content"].as_str().unwrap();

        assert!(content.contains(r"/Captured Errors \(0\)/"));
        assert!(content.contains(r"/grace@trellis\.internal/"));
        assert!(content.contains(r"/\d+\s+\w+/"));
        assert!(content.contains(r"C:\users\dev"));
        assert!(content.contains("A \\(already\\)"));
    }

    #[test]
    fn returns_exact_serde_json_error_when_unrecoverable() {
        let truncated = "{\n  \"summary\": \"incomplete\",\n  \"tasks\": [\n    {\"id\": \"a\"";
        let err = extract_json_with_diagnostics(truncated).unwrap_err();
        assert!(
            err.contains("EOF") || err.contains("line 4"),
            "expected exact serde_json diagnostic, got: {err}"
        );
    }
}
