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

## On-Disk Layout (XDG Data vs. Cache Split)

By default (`factory init`), `factory` adds **zero files** to the target Git repository and separates tiny durable data from heavy disposable caches:

| Platform | Durable Data (`<data_dir>`) | Disposable Cache (`<cache_dir>`) |
|---|---|---|
| **macOS** | `$XDG_DATA_HOME/factory` or `~/Library/Application Support/factory` | `$XDG_CACHE_HOME/factory` or `~/Library/Caches/factory` |
| **Linux** | `$XDG_DATA_HOME/factory` (`~/.local/share/factory`) | `$XDG_CACHE_HOME/factory` (`~/.cache/factory`) |
| **Windows** | `%LOCALAPPDATA%\factory\data` | `%LOCALAPPDATA%\factory\cache` |

Override either root explicitly with `FACTORY_DATA_DIR` / `FACTORY_CACHE_DIR`.

```text
<data_dir>/repos/<repo-key>/
├── repo.json                   # Tracks canonical repo path for `factory clean --global`
├── factory.toml                # Private config (or factory.local.toml overlay in Shared mode)
├── factory.db                  # SQLite database (WAL mode, foreign keys ON)
├── specs/                      # Private specs
├── holdouts/                   # Hidden holdout verification scripts/fixtures
└── steering.md                 # Optional personal notes merged with repo AGENTS.md

<cache_dir>/repos/<repo-key>/
├── watch.lock                  # Exclusive PID lockfile while `factory watch` is active
├── worktrees/<task-id>/        # Isolated git worktree (deleted on merge/cancel)
└── logs/<task-id>/
    ├── attempt-1.prompt.md     # Exact assembled prompt sent to worker
    └── attempt-1.log           # Invoked command + full worker stdout & stderr
```

*(Repositories that explicitly set `factory.state_dir = ".factory"` in a shared `factory.toml` continue storing all of the above inside `<repo>/.factory/`.)*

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
