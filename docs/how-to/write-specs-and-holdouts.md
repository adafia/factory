# How-To: Turn User Stories into Specs, Dependencies, and Holdout Checks

You have two ways to feed work into `factory`:
1. **Interactive `factory intake` (Recommended)** — Point `factory` at a plain user story or ticket and let it ask clarifying questions, draft acceptance criteria, and generate native hidden holdout tests for you.
2. **Direct specs (`factory add`)** — Author a Markdown (`---` YAML frontmatter), YAML, or TOML spec file directly when you want full manual control.

---

## Option 1: Start from a Plain User Story (`factory intake`)

Pass a story file, an inline prompt, or `-` (stdin):

```bash
factory intake stories/password-reset.md
# or:
factory intake "As a user, I want to reset my password via an expiring email link"
```

What happens:
1. **Repo & Story Scan**: Inspects your repo layout, manifests (`package.json`, `Cargo.toml`, `go.mod`, `pyproject.toml`), steering files, and existing task IDs.
2. **Clarifying Questions**: If the story has genuine ambiguities, `factory` asks up to 5 concise questions with suggested defaults (press `Enter` to accept any default, or pass `--yes` to skip Q&A).
3. **Plan & Native Holdout Synthesis**: Generates one or more tasks (as a dependency DAG if multi-step) with Conventional Commit titles, concrete acceptance criteria, and hidden holdout tests tailored to your repo's test stack (Vitest, Jest, pytest, Cargo, Go, or shell).
4. **Sign-Off**: Review the proposed tasks and holdouts, then choose `[a]pprove & queue`, `[r]un now`, `[f]eedback to revise`, or `[c]ancel`.

All generated holdout files and private spec copies are stored outside the repository under your OS data directory (`<data_dir>/repos/<key>/holdouts/` and `specs/`), keeping `git status` spotless.

---

## Option 2: Write a Markdown Spec Directly (`factory add`)

Create a file such as `specs/add-clean.md` with standard `---` YAML frontmatter (rendered natively as a metadata table on GitHub):

```markdown
---
id: add-clean
title: "feat: add `factory clean` command"
max_attempts: 3
timeout_secs: 600
acceptance_criteria:
  - Prunes orphaned git worktrees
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

> **Tip:** Plain Markdown files (starting with `# Title`), standalone `.yaml`/`.yml`, and `.toml` spec files are also accepted. If `title` is omitted in YAML frontmatter, `factory` falls back to a leading `# Heading` in the Markdown body. Note that in YAML, list items or values containing `: ` (colon + space) must be quoted.
>
> **Task ID rules:** Explicit IDs must be `1..=64` characters matching `[a-z0-9][a-z0-9_-]*` (no uppercase, spaces, slashes, `..`, or leading `-`/`_`). Invalid IDs are rejected before touching SQLite or the filesystem.

---

## Chain Tasks into a Dependency DAG

To make Task B wait until Task A has been verified and integrated, enqueue Task A first, then list Task A's ID in Task B's `depends_on`:

```markdown
---
id: add-watch-specs
title: "feat: auto-enqueue specs from specs/ directory"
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

---

## Use Native Holdout Overlays (`overlay_files`)

Holdout checks can run either standalone scripts (referencing `$FACTORY_HOLDOUT_DIR`) or **native project tests** (Vitest, Jest, pytest, Cargo, Go) that need to import modules inside the worktree.

Place your hidden test file inside `<holdout_dir>/<task-id>/` and declare `overlay_files` on the holdout check:

```yaml
holdout_checks:
  - name: auth-acceptance
    command: pnpm test -- packages/auth/__holdout__/reset.holdout.test.ts
    timeout_secs: 180
    overlay_files:
      - source: add-password-reset/reset.holdout.test.ts
        target: packages/auth/__holdout__/reset.holdout.test.ts
```

During execution:
- `FACTORY_HOLDOUT_DIR` is **explicitly stripped** from the worker's environment and the holdout file is **not** in the worktree while the worker runs.
- During Tier 2 verification only, `ShellVerifier` temporarily copies each `source` → `target` inside an RAII guard, runs `command`, and immediately removes the overlaid file and any newly created parent directories (even on failure or timeout).
- Path traversal (`..`) and overwriting existing tracked files are strictly rejected.
- If a holdout check fails, the worker receives its diagnostic `stdout`/`stderr` on retry—never the holdout command string itself.
