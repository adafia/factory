# How-To: Operate Human Gates, Retries, and the Watch Daemon

This guide covers day-to-day operation of a running factory: reviewing output, looping feedback back to workers, recovering from failures, and running continuously.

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

## Run Continuously with `factory watch`

Start the background orchestrator loop to automatically pick up newly enqueued, unblocked, or rejected tasks:

```bash
factory watch --concurrency 2 --poll-ms 2000
```

- On startup, `watch` recovers any tasks left in transient in-flight states (`preparing`, `running`, `verifying`, `integrating`) from a previous crash back to `queued`.
- Press `Ctrl-C` for graceful shutdown (waits for currently spawned tasks to finish).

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
