+++
id = "dag-and-locking"
title = "Add DAG validation, atomic single-task claiming, and watch daemon lockfile"
depends_on = ["task-id-validation"]
max_attempts = 3
timeout_secs = 600
acceptance_criteria = [
  "Validates `depends_on` on enqueue: rejects self-dependencies, unknown task IDs, and cycles",
  "Atomically claims tasks in `FactoryEngine::run_task` (`SqliteStore::claim_task`) so concurrent invocations cannot run the same task twice",
  "Acquires an exclusive lockfile (`.factory/watch.lock`) in `FactoryEngine::watch`, rejecting a second concurrent watcher while automatically cleaning up stale lockfiles from dead PIDs",
  "Detects blocked queued tasks in `drain_queue` (e.g. waiting on a failed or cancelled dependency) and logs a clear `engine.blocked` event",
  "Adds unit and integration tests for DAG validation, atomic claim contention, and watch lock exclusivity"
]

[[holdout_checks]]
name = "dag-and-locking-acceptance"
command = "sh \"$FACTORY_HOLDOUT_DIR/check_dag_and_locking.sh\""
timeout_secs = 300
+++

Harden the orchestrator (`FactoryEngine` and `SqliteStore`) against invalid dependency graphs and concurrent execution races.

### Requirements

1. **DAG validation on enqueue**:
   - When `FactoryEngine::enqueue` is called with non-empty `depends_on`:
     - Validate each dependency ID with `validate_task_id`.
     - Reject self-dependencies (`dep == item.id`).
     - Reject unknown dependencies (any `dep` not present in the `tasks` table).
     - Deduplicate `depends_on` while preserving order.
     - Verify adding the task cannot create a cycle in the dependency graph (and expose a helper to validate an entire graph for cycles).
   - Return a clear `FactoryError` without inserting the invalid task.

2. **Atomic task claiming in `run_task`**:
   - Add `SqliteStore::claim_task(&self, id: &str) -> Result<WorkItem>` that atomically verifies the task is `queued`, checks all `depends_on` tasks are `done`, and transitions `queued -> preparing` in a single guarded SQLite update (`WHERE id = ? AND status = 'queued'`).
   - Use `claim_task` in `FactoryEngine::run_task` (preserving support if a task was already claimed in `Preparing` only via internal `execute_claimed_task`). If another process already claimed the task, return `FactoryError::InvalidTransition`.

3. **Exclusive `watch` lockfile (`.factory/watch.lock`)**:
   - Before entering the `watch` loop, acquire an exclusive lockfile at `<state_dir>/watch.lock` containing the current process PID.
   - Use a RAII guard struct (`WatchLock`) so the lockfile is automatically removed when `watch` exits (normal shutdown or error).
   - If `.factory/watch.lock` already exists:
     - Check whether the recorded PID is still alive (on Unix, e.g. `kill -0 <pid>`).
     - If alive, fail cleanly with a clear error message indicating another `factory watch` instance is already running.
     - If dead/stale, clean up the stale lockfile and acquire the lock.

4. **Blocked-queue telemetry**:
   - When `drain_queue` finishes because no more tasks are runnable, check if any `queued` tasks remain whose dependencies are in `failed` or `cancelled` states and record an `engine.blocked` event for each blocked task.

5. **Tests**:
   - Update any existing test in `crates/factory-core/tests/e2e_factory.rs` that enqueues a dependent task before its upstream dependency.
   - Tests covering self-dependency rejection, missing dependency rejection, cycle detection, concurrent `claim_task` contention (second claim fails cleanly), and `watch.lock` active-PID conflict vs stale-PID recovery.
