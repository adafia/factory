+++
id = "live-events-and-clean"
title = "Stream live lifecycle progress during run/watch and add `factory clean`"
depends_on = ["dag-and-locking"]
max_attempts = 3
timeout_secs = 600
acceptance_criteria = [
  "Adds an event observer callback on `FactoryEngine` so `factory run` and `factory watch` stream live timestamped phase updates to stderr (with `--quiet` to suppress)",
  "Implements `FactoryEngine::clean(options)` returning a serializable `CleanReport` in `factory-core`",
  "Adds `factory clean [--dry-run] [--all-logs] [--json]` subcommand to `factory-cli`",
  "Safely removes orphaned or terminal (`done`/`cancelled`) worktrees and prunes git worktree metadata, never deleting worktrees of active (`queued`, `preparing`, `running`, `verifying`, `awaiting_approval`, `integrating`) tasks",
  "Adds unit and CLI integration tests for live event callbacks and `factory clean` (both `--dry-run` and real cleanup)"
]

[[holdout_checks]]
name = "live-events-and-clean-acceptance"
command = "sh \"$FACTORY_HOLDOUT_DIR/check_live_events_and_clean.sh\""
timeout_secs = 300
+++

Improve operator visibility during long runs and add safe housekeeping for worktrees and logs.

### Requirements

1. **Live event streaming (`factory-core` + `factory-cli`)**:
   - Add an optional event listener hook on `FactoryEngine` (e.g. `with_event_listener(Arc<dyn Fn(&FactoryEvent) + Send + Sync>)`) invoked whenever `FactoryEngine` records a lifecycle event (`sandbox.ready`, `worker.started`, `worker.completed`, `verification.passed`, `verification.failed`, `gate.awaiting_approval`, `task.done`, etc.).
   - In `factory-cli`, attach a stderr listener for `factory run` and `factory watch` that prints concise timestamped progress lines (e.g. `[14:12:24] [add-doctor] worker.started: ...`).
   - Add a `--quiet` / `-q` flag to `factory run` and `factory watch` to suppress live progress lines.

2. **Safe housekeeping (`factory clean`)**:
   - In `factory-core` (e.g. a `clean` module or methods on `FactoryEngine`, re-exported from `lib.rs`), add:
     - `CleanOptions { pub dry_run: bool, pub all_logs: bool }`
     - `CleanReport { pub dry_run: bool, pub removed_worktrees: Vec<PathBuf>, pub removed_logs: Vec<PathBuf>, pub skipped_active: Vec<String> }` (serializable with `serde::Serialize`).
     - `FactoryEngine::clean(&self, opts: CleanOptions) -> Result<CleanReport>`:
       - Scans `.factory/worktrees/*`:
         - If the entry corresponds to an active task (`queued`, `preparing`, `running`, `verifying`, `awaiting_approval`, `integrating`, or `failed`? Preserve `failed` too unless cancelled/done so users can still inspect diffs or retry! Only clean `done`, `cancelled`, or orphaned directories with no task row in SQLite).
         - Records skipped active/failed tasks in `skipped_active`.
         - For removable worktrees, adds path to `removed_worktrees` and (unless `dry_run`) removes it cleanly via `git worktree remove --force` / `remove_dir_all`, then runs `git worktree prune`.
       - When `opts.all_logs` is true, scans `.factory/logs/*` and removes log directories belonging to `done`, `cancelled`, or unknown tasks (never deleting logs for active/failed tasks unless `dry_run` is false and task is terminal/unknown).
   - In `factory-cli`, add `factory clean [--dry-run] [--all-logs] [--json]` printing a concise human summary or pretty JSON.

3. **Tests**:
   - Unit/integration tests confirming the event listener receives lifecycle events during a task run.
   - Tests confirming `factory clean --dry-run` reports orphaned/done worktrees without deleting them, real `factory clean` deletes them while leaving `awaiting_approval` / active worktrees intact, and `--json` outputs valid JSON.
