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
Initializes `factory` for a Git repository with automatic detection of installed coding CLIs (`agy`, `claude`, `codex`, `gemini`) and project verification checks (Node/pnpm/yarn/bun/npm, Rust/Cargo, Go, Python/uv/pytest, Make/Just), then runs `factory doctor`. Defaults to **Private (zero-footprint) mode** with **0 files added to the repository**.

| Option | Description |
|---|---|
| `--shared` | Write `factory.toml` into the repository root for team-shared configuration (still supports a private `factory.local.toml` overlay). |
| `--refresh` | Re-detect project stack and append any newly discovered verification checks to an existing config without overwriting customizations. |
| `--worker <NAME>` | Explicitly select the default worker profile (overrides auto-detection). |
| `--no-doctor` | Skip running `factory doctor` automatically after initialization. |
| `--force` | Overwrite an existing `factory.toml`. |

---

### `factory doctor`
Runs preflight diagnostics on the repository and local environment (`git_repository`, `configuration`, `base_branch`, `state_store`, `default_worker`, `verification_checks`). Works even outside a Git repository or with a missing/invalid `factory.toml`. Exits `0` if all required checks pass (warnings do not fail the report) and non-zero otherwise.

| Option | Description |
|---|---|
| `--json` | Emit full `DoctorReport` as pretty-printed JSON. |

---

### `factory intake <STORY>`
Turns a raw user story (plain prose, Markdown file, pasted ticket, or `-` for stdin) into structured tasks with acceptance criteria and hidden holdout tests using your configured worker. Inspects the repository stack, asks concise clarifying questions if anything is ambiguous, lets you approve or revise the plan, writes generated holdout files outside the repository, and enqueues the resulting task DAG.

| Argument / Option | Description |
|---|---|
| `<STORY>` | Path to a user story file, inline story text, or `-` to read from stdin. |
| `-y`, `--yes` | Skip interactive Q&A and confirmation (accept suggested defaults and enqueue automatically). |
| `--run` | Immediately run the enqueued task(s) after intake sign-off. |
| `--worker <PROFILE>` | Override worker profile for intake and generated tasks. |
| `--auto-approve` | Skip the human approval gate on generated tasks. |
| `-q`, `--quiet` | Suppress live lifecycle progress lines when combined with `--run`. |

---

### `factory add [SPEC]`
Enqueues a new work item into SQLite. Accepts a Markdown (`---` YAML frontmatter or `# Title`), `.yaml`/`.yml`, or `.toml` spec file, inline flags, or both (inline flags override/extend fields from `[SPEC]`). Validates task ID format (`[a-z0-9][a-z0-9_-]*`, 1..=64 chars) and `depends_on` DAG invariants before inserting.

| Argument / Option | Description |
|---|---|
| `[SPEC]` | Optional path to a spec file (`.md`, `.yaml`/`.yml`, or `.toml`). |
| `--id <ID>` | Explicit task ID (auto-generated slug + short UUID if omitted). |
| `--title <TITLE>` | Task title (required if `[SPEC]` is omitted). |
| `--prompt <TEXT>` | Task description / prompt body. |
| `--criteria <TEXT>` | Acceptance criterion (repeatable). |
| `--depends-on <TASK_ID>` | Upstream task ID that must exist in the store and reach `done` first (repeatable). |
| `--worker <PROFILE>` | Override configured worker profile name. |
| `--max-attempts <N>` | Override maximum attempts before failing. |
| `--auto-approve` | Sets `require_approval = false` for this task. |

---

### `factory run [ID]`
Executes a single task (claimed atomically) or drains all runnable queued tasks in dependency order. Streams live timestamped lifecycle events to `stderr` unless `--quiet` is passed.

| Argument / Option | Description |
|---|---|
| `[ID]` | Specific task ID to run. If omitted, drains all runnable queued tasks. |
| `-j`, `--concurrency <N>` | Maximum parallel tasks when draining the queue (defaults to `factory.concurrency`). |
| `-q`, `--quiet` | Suppress live lifecycle progress lines on `stderr`. |

---

### `factory watch`
Runs the orchestrator as a continuous daemon loop until `Ctrl-C`. Acquires an exclusive `.factory/watch.lock` PID lockfile (recovering stale dead PIDs), recovers transient in-flight tasks on startup, and streams live progress to `stderr` unless `--quiet` is passed.

| Option | Description |
|---|---|
| `-j`, `--concurrency <N>` | Maximum parallel tasks (defaults to `factory.concurrency`). |
| `--poll-ms <MS>` | Queue polling interval in milliseconds (defaults to `factory.poll_interval_ms`). |
| `-q`, `--quiet` | Suppress live lifecycle progress lines on `stderr`. |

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

---

### `factory clean`
Safely removes orphaned or terminal (`done`/`cancelled`) worktrees and runs `git worktree prune`. Preserves worktrees and logs for all active (`queued`, `preparing`, `running`, `verifying`, `awaiting_approval`, `integrating`) and `failed` tasks. With `--global`, inspects and cleans all tracked repositories from any directory without requiring a Git repository.

| Option | Description |
|---|---|
| `--dry-run` | Report what would be removed without modifying disk. |
| `--all-logs` | Also remove log directories for `done`, `cancelled`, or unknown tasks. |
| `--global` | Inspect disk usage and clean across all repositories tracked in your global data/cache directories. |
| `--prune-missing` | With `--global`, remove data and cache directories belonging to repositories that no longer exist on disk. |
| `--json` | Emit full `CleanReport` (or `GlobalCleanReport` with `--global`) as pretty-printed JSON. |

---

### `factory update`
Checks GitHub Releases (`adafia/factory`) for a newer version of `factory`, downloads the matching platform archive (`tar.gz` on macOS/Linux, `zip` on Windows), verifies its SHA-256 digest against `SHA256SUMS.txt`, atomically swaps the binary in place, and cleans up the old version (on Windows, any locked `.old` binary is removed automatically on the next `factory` startup). Works from any directory (no Git repository required).

| Option | Description |
|---|---|
| `--check` | Check for updates without downloading or installing. |
| `--pre` | Include pre-releases (e.g., `alpha`/`beta`). Automatically enabled when running a pre-release build. |
| `--version <TAG>` | Install a specific release tag (e.g., `v0.1.0-alpha.2`). |
| `--force` | Reinstall even if already on the target version. |
| `--json` | Emit full `UpdateReport` as pretty-printed JSON. |
