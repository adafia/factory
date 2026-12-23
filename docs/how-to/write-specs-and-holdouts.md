# How-To: Write Specs, Dependencies, and Holdout Checks

Use specs to describe **what** must be true without micromanaging line-by-line edits, and use holdout checks to verify behavior independently of the worker.

## Write a Markdown Spec with YAML Frontmatter

Create a file such as `specs/add-clean.md` with standard `---` YAML frontmatter (rendered natively as a metadata table on GitHub):

```markdown
---
id: add-clean
title: "Add `factory clean` command"
max_attempts: 3
timeout_secs: 600
acceptance_criteria:
  - Prunes orphaned git worktrees under .factory/worktrees
  - Supports --dry-run to preview deletions without modifying disk
  - Includes tests covering dry-run and real cleanup
holdout_checks:
  - name: clean-acceptance
    command: sh "$FACTORY_HOLDOUT_DIR/check_clean.sh"
    timeout_secs: 120
---

Implement a `factory clean` subcommand that removes stale worktrees and
old attempt logs for completed or cancelled tasks.
```

Enqueue it with:

```bash
factory add specs/add-clean.md
```

> **Tip:** Plain Markdown files (starting with `# Title`), standalone `.yaml`/`.yml`, and `.toml` spec files are also accepted. If `title` is omitted in YAML frontmatter, `factory` falls back to a leading `# Heading` in the Markdown body. You can also skip files completely and pass `--title`, `--prompt`, `--criteria`, and `--depends-on` flags to `factory add`.
>
> **Task ID rules:** Explicit IDs must be `1..=64` characters matching `[a-z0-9][a-z0-9_-]*` (no uppercase, spaces, slashes, `..`, or leading `-`/`_`). Invalid IDs are rejected before touching SQLite or the filesystem.

## Chain Tasks into a Dependency DAG

To make Task B wait until Task A has been verified and merged into the base branch, enqueue Task A first, then list Task A's ID in Task B's `depends_on`:

```markdown
---
id: add-watch-specs
title: Auto-enqueue specs from specs/ directory
depends_on:
  - add-clean
---
...
```

On enqueue, `factory` validates `depends_on`—rejecting self-dependencies, unknown task IDs, and cycles, and automatically deduplicating entries.

When you drain the queue with concurrency:

```bash
factory run --concurrency 2
```

- Independent tasks run in parallel in separate git worktrees.
- `add-watch-specs` stays `queued` until `add-clean` reaches `done`.
- If an upstream task reaches `failed` or `cancelled`, `drain_queue` records an `engine.blocked` event for any queued dependents instead of silently stalling.
- Once `add-clean` merges into `main`, `add-watch-specs` branches off the updated `main` so it automatically sees `add-clean`'s code.

## Create Hidden Holdout Acceptance Tests

Holdout checks let you test end-to-end behavior **without letting the worker see or modify the test script**.

1. Put your verification script in `.factory/holdouts/` (or another directory outside the git repo configured via `verification.holdout_dir` in `factory.toml`):
   ```bash
   cat > .factory/holdouts/check_clean.sh <<'EOF'
   #!/bin/sh
   set -eu
   cargo build --offline --bin factory
   ./target/debug/factory clean --dry-run
   EOF
   chmod +x .factory/holdouts/check_clean.sh
   ```
2. Reference it either globally in `factory.toml` under `[[verification.holdout_checks]]` or per-task in the spec's YAML frontmatter:
   ```yaml
   holdout_checks:
     - name: clean-acceptance
       command: sh "$FACTORY_HOLDOUT_DIR/check_clean.sh"
       timeout_secs: 120
   ```
3. Ensure `.factory/` is in `.gitignore` so worktrees do not contain holdout files.

During execution:
- `FACTORY_HOLDOUT_DIR` is **explicitly stripped** from the worker's environment.
- `FACTORY_HOLDOUT_DIR` is injected **only** during Tier 2 (holdout) verification.
- If a holdout check fails, the worker receives its diagnostic `stdout`/`stderr` on retry—never the holdout command string itself.

## Commit Spec Files Before Local Merge

If you store specs under `specs/` inside the repo and use `integration.mode = "local_merge"`, commit your new spec files before running `factory approve` so the main working tree has no dirty tracked files blocking fast-forward merge.
