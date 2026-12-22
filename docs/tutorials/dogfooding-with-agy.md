# Tutorial: Dogfooding `factory` on Itself with `agy`

This repository is configured to build new features onto **itself** using `factory` and the local Antigravity CLI (`agy`). Features such as `factory doctor`, strict task ID validation, process-group timeout cleanup, DAG/lock hardening, live progress streaming, and `factory clean` were all built and verified through this exact workflow.

## How This Repository Is Wired Up

Four pieces connect the primitives for dogfooding:

1. **Repo memory (`AGENTS.md`)** — Describes the two-crate architecture (`factory-core` + `factory-cli`), error-handling conventions, and testing rules. `ContextAssembler` injects this into every worker prompt automatically.
2. **Factory config (`factory.toml`)** — Sets:
   - `worker.default = "agy"` with `args = ["--dangerously-skip-permissions"]` (so `agy` runs non-interactively inside the isolated worktree using your existing `agy` login).
   - Repo check `cargo-test` (`cargo test --offline`).
   - `integration.mode = "local_merge"` with rebase and post-rebase re-verification enabled.
   - `policy.require_approval = true` so every change waits for your review before merging into `main`.
3. **Task specifications (`specs/*.md`)** — Declare goals, dependencies (`depends_on`), acceptance criteria, and holdout checks.
4. **Hidden holdout tests (`.factory/holdouts/*.sh`)** — Live inside `.factory/` (which is gitignored and never exposed to the worker). After `agy` finishes, the verifier runs these independent checks against the candidate worktree.

## Step 1: Run Preflight Diagnostics

Build the CLI and verify the repository and `agy` worker are healthy:

```bash
cargo build --offline
./target/debug/factory doctor
```

All 6 checks (`git_repository`, `configuration`, `base_branch`, `state_store`, `default_worker`, `verification_checks`) should report `PASS`.

## Step 2: Author a Spec and Optional Holdout Check

Create a new spec under `specs/` (see [Write Specs, Dependencies, and Holdout Checks](../how-to/write-specs-and-holdouts.md)) and, if desired, a matching hidden verification script under `.factory/holdouts/`:

```bash
git add specs/your-next-feature.md
git commit -m "Add spec for your-next-feature"
```

## Step 3: Enqueue and Run

```bash
./target/debug/factory add specs/your-next-feature.md
./target/debug/factory run --concurrency 2
```

As tasks execute, `factory` streams live timestamped phase transitions to stderr (`sandbox.ready` → `worker.started` → `worker.completed` → `verification.passed` → `gate.awaiting_approval`). Pass `--quiet` to suppress live lines.

## Step 4: Inspect and Pass the Human Gate

Review the candidate diff, event log, and verification report:

```bash
./target/debug/factory inspect <task-id>
./target/debug/factory diff <task-id>
./target/debug/factory logs <task-id>
```

- **Approve and integrate into `main`**:
  ```bash
  ./target/debug/factory approve <task-id>
  ```
  `factory` rebases `factory/<task-id>` onto `main`, re-verifies all repo and holdout checks on the rebased tip, fast-forward merges into `main`, and removes the worktree.

- **Or reject with concrete feedback**:
  ```bash
  ./target/debug/factory reject <task-id> --feedback "Move helper into factory-core and add a unit test"
  ./target/debug/factory run <task-id>
  ```

## Step 5: Rebuild and Clean Up

After approving, rebuild `factory` so the newly merged feature is active on `main`, and preview cleanup if desired:

```bash
cargo build --offline
cargo test --offline
./target/debug/factory clean --dry-run
```
