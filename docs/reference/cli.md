# Reference: CLI Commands

Binary name: `factory` (built from `crates/factory-cli`).

## Global Options

| Option | Description |
|---|---|
| `--repo <PATH>` | Path inside the target Git repository. Walks upward to locate `.git`. Defaults to current working directory. |
| `-h`, `--help` | Print help for `factory` or any subcommand. |
| `-V`, `--version` | Print CLI version. |

---

## Commands

### `factory init`
Initializes `factory.toml` and `.factory/` (`factory.db`, `worktrees/`, `logs/`, `holdouts/`) in a Git repository. Auto-detects the current Git branch for `factory.base_branch`.

| Option | Description |
|---|---|
| `--force` | Overwrite an existing `factory.toml`. |

---

### `factory add [SPEC]`
Enqueues a new work item into SQLite. Accepts a Markdown (`+++` TOML frontmatter or `# Title`) or `.toml` spec file, inline flags, or both (inline flags override/extend fields from `[SPEC]`).

| Argument / Option | Description |
|---|---|
| `[SPEC]` | Optional path to a spec file (`.md` or `.toml`). |
| `--id <ID>` | Explicit task ID (auto-generated slug + short UUID if omitted). |
| `--title <TITLE>` | Task title (required if `[SPEC]` is omitted). |
| `--prompt <TEXT>` | Task description / prompt body. |
| `--criteria <TEXT>` | Acceptance criterion (repeatable). |
| `--depends-on <TASK_ID>` | Upstream task ID that must reach `done` first (repeatable). |
| `--worker <PROFILE>` | Override configured worker profile name. |
| `--max-attempts <N>` | Override maximum attempts before failing. |
| `--auto-approve` | Sets `require_approval = false` for this task. |

---

### `factory run [ID]`
Executes a single task or drains all runnable queued tasks in dependency order.

| Argument / Option | Description |
|---|---|
| `[ID]` | Specific task ID to run. If omitted, drains all runnable queued tasks. |
| `-j`, `--concurrency <N>` | Maximum parallel tasks when draining the queue (defaults to `factory.concurrency`). |

---

### `factory watch`
Runs the orchestrator as a continuous daemon loop until `Ctrl-C`. Recovers transient in-flight tasks on startup.

| Option | Description |
|---|---|
| `-j`, `--concurrency <N>` | Maximum parallel tasks (defaults to `factory.concurrency`). |
| `--poll-ms <MS>` | Queue polling interval in milliseconds (defaults to `factory.poll_interval_ms`). |

---

### `factory status`
Lists all tasks in creation order with status, attempts, worker, and title.

| Option | Description |
|---|---|
| `--json` | Emit full `WorkItem` array as pretty-printed JSON. |

---

### `factory inspect <ID>`
Prints detailed metadata for a task: status, base branch, candidate branch, worktree path, attempts, dependencies, acceptance criteria, last feedback, attempt summaries, and the 10 most recent events.

---

### `factory logs <ID>`
Displays worker stdout/stderr log output and the structured verification report for an attempt, or the full event timeline.

| Option | Description |
|---|---|
| `--attempt <N>` | Specific attempt number (defaults to latest attempt). |
| `--events` | Print only the chronological event log from SQLite. |

---

### `factory diff <ID>`
Prints the unified Git diff of the task's candidate changes against its `base_branch` (including both committed and uncommitted worktree changes; falls back to branch diff if the worktree was cleaned up).

---

### `factory approve <ID>`
Passes the human gate for a task in `awaiting_approval` and invokes the integrator (rebase → optional post-rebase re-verify → merge or keep branch → optional cleanup).

---

### `factory reject <ID>`
Rejects a task in `awaiting_approval`, stores human feedback in `last_feedback`, ensures at least one remaining attempt, and moves the task back to `queued`.

| Option | Description |
|---|---|
| `-f`, `--feedback <TEXT>` | Required review feedback injected into the next worker prompt. |

---

### `factory retry <ID>`
Moves a `failed` task back to `queued`, ensuring at least one remaining attempt.

---

### `factory cancel <ID>`
Marks a task `cancelled` and cleans up its git worktree (preserving the git branch).
