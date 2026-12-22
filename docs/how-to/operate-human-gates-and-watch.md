# How-To: Operate Human Gates, Watch Daemon, Diagnostics & Cleanup

This guide covers day-to-day operation of a running factory: preflight checks, live monitoring, reviewing output, looping feedback back to workers, housekeeping, and running continuously.

## Verify Your Setup with `factory doctor`

Before starting a run (or when troubleshooting), run preflight diagnostics:

```bash
factory doctor
factory doctor --json
```

`doctor` checks your Git repository & working tree, `factory.toml` validity, `base_branch` existence, SQLite state store health, default worker binary availability on `PATH`, and configured verification checks. It exits non-zero if any required check fails.

## Monitor Live Progress (or Suppress Output)

By default, `factory run` and `factory watch` stream timestamped lifecycle events to `stderr`:

```text
[02:46:37] [my-task] sandbox.ready: Prepared worktree ...
[02:46:37] [my-task] worker.started: Started worker `agy` (attempt 1/3)
[02:51:56] [my-task] worker.completed: Worker `agy` completed in 318747ms
[02:52:06] [my-task] verification.passed: verification passed (2/2 checks)
[02:52:06] [my-task] gate.awaiting_approval: All verification checks passed; waiting for human approval
```

Pass `--quiet` / `-q` to silence stderr progress lines in scripts:

```bash
factory run --quiet
factory watch --concurrency 2 --quiet
```

## Review and Approve a Task at the Human Gate

When `policy.require_approval = true` (the default), verified tasks stop at `awaiting_approval`.

1. List tasks waiting for review:
   ```bash
   factory status
   ```
2. Inspect metadata, verification results, logs, and the exact candidate diff:
   ```bash
   factory inspect <task-id>
   factory logs <task-id>
   factory diff <task-id>
   ```
3. Approve to rebase, re-verify, and merge into the base branch:
   ```bash
   factory approve <task-id>
   ```

## Reject a Task with Review Feedback

If the candidate code passed automated checks but needs design or style changes:

```bash
factory reject <task-id> --feedback "Extract helper into factory-core instead of main.rs"
```

What happens:
- Your feedback is saved as `last_feedback`.
- If the task already used all `max_attempts`, `factory` automatically grants one additional attempt.
- The task moves back to `queued`.
- The next `factory run` (or active `factory watch` daemon) injects your feedback under `## Feedback from Previous Attempt` and resumes in the existing worktree.

## Retry or Cancel a Failed Task

If a task hits `failed` (for example, after exhausting attempts or hitting a rebase conflict):

1. Diagnose the cause:
   ```bash
   factory inspect <task-id>
   factory logs <task-id> --events
   ```
2. Fix any external blocker (e.g., commit dirty files on `main`, fix a misconfigured check in `factory.toml`), then re-queue:
   ```bash
   factory retry <task-id>
   factory run <task-id>
   ```
3. Or abandon the task and remove its worktree:
   ```bash
   factory cancel <task-id>
   ```

## Clean Up Stale Worktrees and Logs

Preview what would be removed without touching disk:

```bash
factory clean --dry-run
factory clean --dry-run --all-logs --json
```

Run cleanup:

```bash
factory clean            # removes worktrees for done, cancelled, or unknown tasks + git worktree prune
factory clean --all-logs # also removes log directories for done, cancelled, or unknown tasks
```

`factory clean` never deletes worktrees or logs belonging to active (`queued`, `preparing`, `running`, `verifying`, `awaiting_approval`, `integrating`) or `failed` tasks so you can always inspect diffs or retry.

## Run Continuously with `factory watch`

Start the background orchestrator loop to automatically pick up newly enqueued, unblocked, or rejected tasks:

```bash
factory watch --concurrency 2 --poll-ms 2000
```

- **Exclusive lockfile**: `watch` acquires `.factory/watch.lock` with its PID and fails cleanly if another live `watch` process already owns the repo. Stale lockfiles from dead PIDs are recovered automatically.
- **Crash recovery**: On startup, `watch` recovers any tasks left in transient in-flight states (`preparing`, `running`, `verifying`, `integrating`) back to `queued`.
- Press `Ctrl-C` for graceful shutdown (waits for currently spawned tasks to finish and removes `.factory/watch.lock`).

## Enable Autonomous ("Dark Factory") Mode

To skip the human gate and auto-integrate as soon as all repo and holdout checks pass:

- **Per task**: pass `--auto-approve` to `factory add`, or set `require_approval = false` in the spec frontmatter.
- **Globally**: set `require_approval = false` under `[policy]` in `factory.toml`.

If you want autonomous execution *without* merging directly into `main`, set:

```toml
[integration]
mode = "branch_only"
cleanup_worktree = false

[policy]
require_approval = false
```

Verified work will land cleanly on `factory/<task-id>` branches ready for manual review or pull requests.
