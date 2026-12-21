+++
id = "task-id-validation"
title = "Enforce strict task ID validation to prevent path traversal and bad git refs"
max_attempts = 3
timeout_secs = 600
acceptance_criteria = [
  "Adds a public `validate_task_id(id: &str) -> Result<()>` helper in factory-core",
  "Accepts IDs 1..=64 chars matching `[a-z0-9][a-z0-9_-]*` and rejects reserved IDs like `_engine`, path traversal (`..`, `/`, `\\`), uppercase, whitespace, and invalid git ref characters",
  "Enforces validation in `WorkSpec::try_into_work_item` (or `FactoryEngine::enqueue`), `SqliteStore::insert_task`, and `GitWorktreeSandbox::prepare`",
  "CLI `factory add --id <invalid>` fails cleanly with a clear error message and non-zero exit code without mutating SQLite",
  "Adds unit and integration tests covering valid and malicious/invalid task IDs"
]

[[holdout_checks]]
name = "task-id-validation-acceptance"
command = "sh \"$FACTORY_HOLDOUT_DIR/check_task_id_validation.sh\""
timeout_secs = 300
+++

Harden task ID handling across `factory-core` and `factory-cli` so task IDs can safely be used in filesystem paths (`.factory/worktrees/<id>`, `.factory/logs/<id>`) and git branch names (`factory/<id>`).

### Requirements

1. **Validation helper (`factory-core`)**:
   - Add `pub fn validate_task_id(id: &str) -> Result<()>` in `spec.rs` (and re-export it from `lib.rs`).
   - Rules for a valid task ID:
     - Length between `1` and `64` characters inclusive.
     - First character must be ASCII lowercase alphanumeric (`a-z` or `0-9`).
     - Remaining characters must be ASCII lowercase alphanumeric, `-`, or `_`.
     - Reject anything containing `..`, `/`, `\`, spaces, uppercase letters, or leading `-`/`_`.
   - Return `FactoryError::SpecParse` (or a dedicated `FactoryError::InvalidTaskId`) with a clear diagnostic message on invalid IDs.

2. **Enforcement points**:
   - Add `WorkSpec::try_into_work_item(self, cfg: &FactoryConfig) -> Result<WorkItem>` (keep `into_work_item` if useful for backwards compatibility or update all callers cleanly) and validate explicit `id` values before building `WorkItem`.
   - Validate `item.id` inside `FactoryEngine::enqueue`, `SqliteStore::insert_task`, and `GitWorktreeSandbox::prepare` (defense in depth).
   - Ensure `slugify_id` always produces IDs that pass `validate_task_id`.

3. **Tests**:
   - Add unit tests for `validate_task_id` covering valid IDs (`add-doctor`, `a`, `task_1-2`) and invalid IDs (empty, >64 chars, `../escape`, `foo/bar`, `UpperCase`, `-leading`, `_engine`, `has space`).
   - Add an integration test verifying `FactoryEngine::enqueue` rejects `../escape` without inserting a row into SQLite.
