# Reference: State Machine, Events & On-Disk Storage

## Task Lifecycle (`TaskStatus`)

```text
                       ┌──────────────────────────────────────┐
                       │         retry / feedback loop        │
                       ▼                                      │
  [queued] ──► [preparing] ──► [running] ──► [verifying] ─────┘ (fail & attempts left)
     ▲                                            │
     │                                    (all checks pass)
     │                                            │
     │                          ┌─────────────────┴─────────────────┐
     │                   require_approval=true              require_approval=false
     │                          │                                   │
     │                          ▼                                   ▼
     └── reject ─── [awaiting_approval] ── approve ────────► [integrating] ──► [done]
                                                                    │
                                                            (integration error)
                                                                    ▼
                                                                [failed] ── retry ──► [queued]

  (any state) ── cancel ──► [cancelled]
```

### Status Definitions

| Status | Meaning |
|---|---|
| `queued` | Waiting to be claimed (may still be waiting on `depends_on` tasks to reach `done`). |
| `preparing` | Claimed by orchestrator; creating/reusing git worktree and branch. |
| `running` | Worker process is actively executing inside the worktree. |
| `verifying` | Worker exited `0` and changes were committed; running repo + holdout checks. |
| `awaiting_approval` | Verification passed; paused at the human gate for `approve` or `reject`. |
| `integrating` | Serialized merge queue: rebasing onto `base_branch`, re-verifying, merging. |
| `done` | Terminal success state. |
| `failed` | Terminal failure state (exhausted `max_attempts`, sandbox error, or integration error); recoverable via `factory retry`. |
| `cancelled` | Terminal state set by `factory cancel`. |

On startup of `drain_queue` (`factory run`) or `factory watch`, any task stuck in an in-flight state (`preparing`, `running`, `verifying`, `integrating`) is automatically recovered back to `queued`.

### Attempt Lifecycle (`AttemptStatus`)

Each execution of a worker creates an `AttemptRecord` with status `running`, finishing as `passed`, `failed`, or `rejected`.

---

## On-Disk Layout (`.factory/`)

`.factory/` is gitignored and holds all local runtime state:

```text
.factory/
├── factory.db                  # SQLite database (WAL mode, foreign keys ON)
├── watch.lock                  # Exclusive PID lockfile while `factory watch` is active
├── holdouts/                   # Hidden holdout verification scripts/fixtures
├── worktrees/
│   └── <task-id>/              # Isolated git worktree on branch factory/<task-id>
└── logs/
    └── <task-id>/
        ├── attempt-1.prompt.md # Exact assembled prompt sent to worker
        └── attempt-1.log       # Invoked command + full worker stdout & stderr
```

---

## SQLite Schema (`factory.db`)

Managed in `crates/factory-core/src/store.rs` with automatic schema creation on open.

### `tasks`
Stores one row per `WorkItem` (`id`, `title`, `description`, `acceptance_criteria_json`, `base_branch`, `worker`, `depends_on_json`, `max_attempts`, `timeout_secs`, `require_approval`, `holdout_checks_json`, `status`, `branch_name`, `worktree_path`, `current_attempt`, `last_feedback`, `created_at`, `updated_at`).

Runnable tasks are claimed atomically inside mutex-guarded updates (`claim_runnable_tasks` for queue draining/watching and `claim_task` for single-task `factory run <id>`) that verify `status = 'queued'` and every `depends_on` ID has `status = 'done'` before transitioning `queued → preparing`.

### `attempts`
Stores one row per worker attempt (`id`, `task_id`, `attempt_num`, `worker_name`, `status`, `worker_exit_code`, `log_path`, `verification_json`, `summary`, `started_at`, `finished_at`).

### `events`
Append-only telemetry ledger (`id`, `task_id`, `attempt_num`, `event_type`, `message`, `metadata_json`, `created_at`).

Common `event_type` values:
- `task.queued`, `task.retried`, `task.cancelled`, `task.done`, `task.failed`, `task.error`
- `engine.recover`, `engine.blocked`
- `sandbox.ready`, `sandbox.failed`
- `worker.started`, `worker.completed`, `worker.failed`
- `verification.passed`, `verification.failed`
- `gate.awaiting_approval`, `gate.approved`, `gate.rejected`
- `integration.failed`
