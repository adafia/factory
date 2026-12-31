# Reference: Configuration (`factory.toml`) & Spec Format

## `factory.toml` Schema

Resolution order:
1. **Shared mode**: `<repo>/factory.toml` (with optional personal overlay at `<data_dir>/repos/<repo-key>/factory.local.toml`).
2. **Private mode (default on `factory init`)**: `<data_dir>/repos/<repo-key>/factory.toml` (zero files added to the repository).

Every section and field has defaults.

### `[factory]`

| Key | Type | Default | Description |
|---|---|---|---|
| `base_branch` | string | `"main"` | Default target branch for sandboxes and integration. |
| `state_dir` | path? | *unset (XDG data/cache split)* | Optional legacy override placing DB, worktrees, logs, and holdouts inside a single directory (e.g. `".factory"`). When omitted, durable data lives in the OS data dir and disposable worktrees/logs live in the OS cache dir. |
| `concurrency` | integer | `2` | Default max parallel workers in `run` / `watch`. |
| `default_max_attempts` | integer | `3` | Default attempt budget per task. |
| `default_timeout_secs` | integer | `600` | Default per-attempt worker timeout in seconds. |
| `poll_interval_ms` | integer | `2000` | Default queue polling interval for `factory watch`. |

### `[context]`

| Key | Type | Default | Description |
|---|---|---|---|
| `steering_files` | list[string] | `["AGENTS.md", "CLAUDE.md"]` | Repo-relative files read from the worktree and injected under `## Repository Guidelines`. |
| `max_feedback_chars` | integer | `12000` | Character cap for failure/review feedback injected into retry prompts. |

### `[worker]` & `[worker.profiles.<name>]`

| Key | Type | Default | Description |
|---|---|---|---|
| `worker.default` | string | `"claude"` (sample config uses `"agy"`) | Default profile name when a task does not specify `worker`. |
| `kind` | enum | *required* | One of `"agy"`, `"claude"`, `"codex"`, `"gemini"`, `"shell"`. |
| `command` | string? | *derived from `kind`* | Optional binary path/name override (`agy`, `claude`, `codex`, `gemini`, or `sh`/`cmd` for `shell`). |
| `args` | list[string] | `[]` | Extra CLI arguments. Supports template placeholders below. |
| `env` | map[string,string] | `{}` | Additional environment variables passed to the worker process. |
| `timeout_secs` | integer? | `null` | Optional profile-level timeout overriding `task.timeout_secs`. |

Built-in fallback profiles exist for `"agy"`, `"claude"`, `"codex"`, and `"gemini"` even if not explicitly declared under `[worker.profiles.*]`.

#### Argument Placeholders

| Placeholder | Value |
|---|---|
| `{prompt}` | Full assembled prompt text |
| `{prompt_file}` | Path to `.factory/logs/<task-id>/attempt-<n>.prompt.md` |
| `{worktree}` | Absolute path to the task's git worktree |
| `{task_id}` | Task identifier |

### `[verification]`

| Key | Type | Default | Description |
|---|---|---|---|
| `holdout_dir` | path? | `.factory/holdouts` | Directory exposed via `$FACTORY_HOLDOUT_DIR` to holdout checks only. |
| `checks` | list[CheckSpec] | `[]` | Tier 1 (repo) checks run inside the worktree via the platform shell (`sh -c` on Unix, `cmd /C` on Windows). |
| `holdout_checks` | list[CheckSpec] | `[]` | Tier 2 (global holdout) checks run with `$FACTORY_HOLDOUT_DIR` set. |

#### `CheckSpec` Fields

| Key | Type | Default | Description |
|---|---|---|---|
| `name` | string | *required* | Human-readable check name shown in reports and logs. |
| `command` | string | *required* | Shell command executed via `sh -c` (Unix) or `cmd /C` (Windows). |
| `timeout_secs` | integer | `300` | Timeout in seconds for this check. |
| `overlay_files` | list[{source, target}] | `[]` | For Tier 2 holdout checks: relative holdout files temporarily copied from `$FACTORY_HOLDOUT_DIR/<source>` to `<worktree>/<target>` while the check runs and automatically removed afterward (enables native Vitest/Jest/pytest/Cargo holdout tests without exposing them to the worker). |

### `[integration]`

| Key | Type | Default | Description |
|---|---|---|---|
| `mode` | enum | `"local_merge"` | `"local_merge"` merges into `base_branch`; `"branch_only"` stops with a verified branch. |
| `branch_prefix` | string | `"factory/"` | Prefix for task branches (`<prefix><task-id>`). |
| `rebase` | bool | `true` | Rebase task branch onto latest `base_branch` before integrating. |
| `reverify_after_rebase` | bool | `true` | Re-run full verification suite on the rebased tip before merging. |
| `cleanup_worktree` | bool | `true` | Remove task worktree after integration (also deletes branch if merged in `local_merge` mode). |

### `[policy]`

| Key | Type | Default | Description |
|---|---|---|---|
| `require_approval` | bool | `true` | When `true`, verified tasks pause at `awaiting_approval` until `factory approve` or `factory reject`. |

### `[retention]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_log_age_days` | integer | `14` | Opportunistically prune terminal/orphaned task logs older than this many days (`0` disables). |
| `max_failed_worktree_age_days` | integer | `7` | Opportunistically prune failed task worktrees older than this many days (`0` disables). |

---

## Spec File Format (`WorkSpec`)

Four formats are supported by `factory add <file>`:
1. **Markdown with `---` YAML frontmatter** (recommended): YAML frontmatter fields below + Markdown body as `description`. If `title` is omitted in YAML, a leading `# Heading` in the Markdown body is used.
2. **YAML file (`.yaml` / `.yml`)**: full `WorkSpec` struct directly in YAML.
3. **TOML file (`.toml`)**: full `WorkSpec` struct directly in TOML (including `description`).
4. **Plain Markdown (`.md`)**: first `# Heading` becomes `title`; remaining lines become `description`.

### Spec Fields

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | string | No | Unique task ID (`1..=64` chars matching `[a-z0-9][a-z0-9_-]*`; auto-slugged + 6-char UUID if omitted). |
| `title` | string | Yes* | Concise task title (*optional in YAML frontmatter if the Markdown body starts with `# Title`). |
| `description` | string | No | Detailed requirements (Markdown body in frontmatter format). |
| `acceptance_criteria` | list[string] | No | Bullet list injected into worker prompt. |
| `base_branch` | string | No | Overrides `factory.base_branch`. |
| `worker` | string | No | Overrides `worker.default`. |
| `depends_on` | list[string] | No | Existing task IDs that must reach `done` first. Validated on enqueue (no self-deps, unknown IDs, or cycles; deduplicated preserving order). |
| `max_attempts` | integer | No | Overrides `factory.default_max_attempts`. |
| `timeout_secs` | integer | No | Overrides `factory.default_timeout_secs`. |
| `require_approval` | bool | No | Overrides `policy.require_approval`. |
| `holdout_checks` | list[CheckSpec] | No | Task-specific holdout checks appended to global `verification.holdout_checks`. |

---

## Environment Variables Contract

| Variable | Available in Worker | Available in Repo Checks | Available in Holdout Checks | Value |
|---|---|---|---|---|
| `FACTORY_TASK_ID` | Yes | Yes | Yes | Current task ID |
| `FACTORY_ATTEMPT` | Yes | No | No | 1-based attempt number |
| `FACTORY_PROMPT_FILE` | Yes | No | No | Path to written attempt prompt file |
| `FACTORY_HOLDOUT_DIR` | **Explicitly removed** | **Explicitly removed** | **Yes** | Resolved `verification.holdout_dir` path |
