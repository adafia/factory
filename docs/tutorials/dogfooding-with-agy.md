# Tutorial: Dogfooding `factory` on Itself with `agy`

This repository is already configured to build new features onto **itself** using `factory` and the local Antigravity CLI (`agy`). This walkthrough catches you up on what is currently set up and how to complete (or repeat) a dogfooding cycle.

## How This Repository Is Wired Up

Four files connect the primitives for dogfooding:

1. **Repo memory (`AGENTS.md`)** — Describes the two-crate architecture (`factory-core` + `factory-cli`), error-handling conventions, and testing rules. `ContextAssembler` injects this into every worker prompt automatically.
2. **Factory config (`factory.toml`)** — Sets:
   - `worker.default = "agy"` with `args = ["--dangerously-skip-permissions"]` (so `agy` runs non-interactively inside the isolated worktree using your existing `agy` login).
   - Repo check `cargo-test` (`cargo test --offline`).
   - `integration.mode = "local_merge"` with rebase and post-rebase re-verification enabled.
   - `policy.require_approval = true` so every change waits for your review before merging into `main`.
3. **Task specification (`specs/add-doctor.md`)** — Declares the goal, acceptance criteria, and a holdout check for adding a `factory doctor` preflight command.
4. **Hidden holdout test (`.factory/holdouts/check_doctor.sh`)** — Lives inside `.factory/` (which is gitignored and never exposed to the worker). After `agy` finishes, the verifier builds the candidate binary and tests `factory doctor`, `factory doctor --json`, and non-zero exit behavior on a broken config.

## Step 1: Check Current Queue State

From the root of `software-factory`:

```bash
./target/debug/factory status
./target/debug/factory inspect add-doctor
```

You will see `add-doctor` is currently in `awaiting_approval` after passing `2/2` checks (`cargo-test` and `doctor-acceptance`) on attempt `1/3`.

## Step 2: Review What the Factory Produced

Inspect the exact code diff and the worker + verifier trace:

```bash
./target/debug/factory diff add-doctor
./target/debug/factory logs add-doctor
```

## Step 3: Approve (or Reject with Feedback)

- **If the diff looks good**, approve and integrate it into `main`:
  ```bash
  ./target/debug/factory approve add-doctor
  ```
  `factory` will rebase `factory/add-doctor` onto `main`, re-run both checks, fast-forward merge into `main`, and remove `.factory/worktrees/add-doctor`.

- **If you want changes**, reject with concrete feedback:
  ```bash
  ./target/debug/factory reject add-doctor --feedback "Include git version in the git_repository check"
  ./target/debug/factory run add-doctor
  ```
  `factory` re-queues the task, injects your feedback into the next prompt, and runs `agy` again in the same worktree.

## Step 4: Rebuild and Try the New Feature

Once approved and merged into `main`, rebuild the binary so `main`'s new `factory doctor` command is active:

```bash
cargo build --offline
./target/debug/factory doctor
./target/debug/factory doctor --json
```

## Step 5: Queue the Next Self-Improvement

To keep dogfooding, create a new spec under `specs/` (see [Write Specs, Dependencies, and Holdout Checks](../how-to/write-specs-and-holdouts.md)), commit it, and run:

```bash
./target/debug/factory add specs/your-next-feature.md
./target/debug/factory run
```
