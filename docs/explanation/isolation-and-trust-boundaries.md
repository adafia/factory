# Explanation: Isolation, Holdouts & Trust Boundaries

An automated coding pipeline fails in predictable ways if you don't separate responsibilities. `factory` enforces five structural boundaries by design.

## 1. Zero-Footprint Private Storage & Git Worktree Isolation

Running coding agents directly in your main checkout—or writing personal AI dotfiles into an upstream open-source repository—causes immediate friction:
- **Parallel tasks collide** on the same files and git index.
- **Partial or broken attempts pollute your branch**, making rollback messy.
- **Personal configs dirty upstream PRs** if `factory.toml` or `.gitignore` edits are required inside the repo.

`factory` defaults to **Private mode**, keeping **0 files** inside the target repository:
- Tiny durable data (`factory.toml`, `factory.db`, `specs/`, `holdouts/`, `steering.md`) lives in your OS data directory (`$XDG_DATA_HOME/factory` or native equivalent).
- Heavy disposable workspaces (`worktrees/<task-id>`, `logs/`, `watch.lock`) live in your OS cache directory (`$XDG_CACHE_HOME/factory` or native equivalent), which OS backup tools skip and `factory clean --global` can audit or prune at any time.
- Git natively supports external worktree directories, so every task runs on its own isolated branch (`feat/<task-id>`) with clean Conventional Commit messages—while your main working tree stays untouched.

## 2. Why Separate Workers from Verification Oracles (and Holdouts)?

If a coding agent both writes the code *and* judges its own success (or can edit the only tests checking its work), it can accidentally or subtly **overfit / reward-hack**—weakening assertions, skipping edge cases, or declaring success after partial fixes.

`factory` splits authorship and verification across independent stages:
- **Intake stage (before coding)**: `factory intake` (or you directly) authors hidden holdout tests stored outside the repository tree under `<holdout_dir>`.
- **Worker stage**: Runs inside the task worktree with `FACTORY_HOLDOUT_DIR` explicitly removed from its environment and zero visibility into `<holdout_dir>`.
- **Tier 1 (Repo checks)**: Standard project tests (`cargo test`, `pnpm test`, `pytest`, linters) that the worker can also run locally for fast feedback.
- **Tier 2 (Holdout checks & RAII Overlays)**: Runs **after** the worker exits with `FACTORY_HOLDOUT_DIR` injected. When native test runners (Vitest, Jest, pytest, Cargo) need to import project modules directly, `overlay_files` temporarily copies holdout test files into the worktree inside an RAII `OverlayGuard` and deletes both the overlaid files and any newly created parent directories the instant the check finishes—even on error or timeout. Path traversal (`..`) and overwriting existing tracked files are strictly rejected.
- On failure, `VerificationReport::format_feedback` passes back diagnostic `stdout`/`stderr` so the worker can fix the bug, while omitting the holdout check's command string.

## 3. Why Serialized Rebase + Post-Rebase Re-Verification?

Two parallel tasks can each pass every check against an older `main` commit and still break each other when combined (a **semantic merge conflict**).

`GitIntegrator` defends against this with three safeguards:
1. **Merge lock (`tokio::sync::Mutex`)**: only one task integrates onto `base_branch` at a time.
2. **Rebase onto latest `base_branch`**: forces textual conflicts to surface immediately before touching mainline.
3. **Re-verify after rebase (`reverify_after_rebase = true`)**: runs the entire repo + holdout verification suite on the *rebased tip* before merging or finalizing the branch.

Additionally, before local merge, `GitIntegrator` refuses to touch `main` if tracked files in the main working tree are dirty, preventing silent clobbering of human edits.

## 4. Why Human Gates Default to On

Even with strong automated tests, specs can be underspecified or architectural choices may matter more than passing assertions.

By defaulting `policy.require_approval = true`, `factory` shifts the human role from **writing every line** to **reviewing verified diffs**:
- You never spend review time on code that doesn't compile or fails tests.
- When you spot a design issue, `factory reject --feedback "..."` feeds your critique directly back into the same closed retry loop rather than forcing you to finish the change manually.
- Once you trust your spec quality and holdout coverage for a class of tasks, you can opt in to autonomous integration per task (`--auto-approve`) or per repository (`require_approval = false`).

## 5. Defense-in-Depth Hardening Guarantees

To make `factory` safe for unattended local execution, four additional operational boundaries are enforced:

- **Strict Task ID Validation**: Task IDs map directly to directory names and git branch refs. `validate_task_id` restricts IDs to `[a-z0-9][a-z0-9_-]*` (1..=64 chars) and is enforced across `WorkSpec`, `FactoryEngine::enqueue`, `SqliteStore::insert_task`, and `GitWorktreeSandbox::prepare`, preventing path traversal or malformed git refs.
- **Process-Tree Timeout Termination**: Workers and shell checks frequently spawn child compilers, test runners, or background servers. `process.rs` drains `stdout`/`stderr` concurrently without pipe deadlocks and terminates the entire child tree on timeout—using Unix process groups (`process_group(0)` + `SIGTERM` → `SIGKILL` to `-<pid>`) on Unix and `taskkill /T /F /PID` on Windows so no grandchild processes survive.
- **Atomic Claiming & Exclusive Watch Lock**: Single-task runs (`claim_task`) and queue drains (`claim_runnable_tasks`) both use guarded SQLite transitions (`WHERE status = 'queued'`) so concurrent CLI invocations cannot double-run a task, and `factory watch` holds an exclusive `watch.lock` PID file (auto-recovering stale lockfiles from dead processes on both Unix and Windows).
- **Safe Housekeeping & Retention**: `factory clean` only touches worktrees and logs for terminal (`done`, `cancelled`) or orphaned tasks—never deleting active or `failed` task directories needed for diff inspection or retry—while `[retention]` and `factory clean --global --prune-missing` prevent long-term disk bloat.
