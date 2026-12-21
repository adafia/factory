# Explanation: Isolation, Holdouts & Trust Boundaries

An automated coding pipeline fails in predictable ways if you don't separate responsibilities. `factory` enforces four structural boundaries by design.

## 1. Why Git Worktrees (Instead of Editing Your Working Directory)?

Running coding agents directly in your main checkout causes two immediate problems:
- **Parallel tasks collide** on the same files and git index.
- **Partial or broken attempts pollute your branch**, making rollback messy.

`GitWorktreeSandbox` gives every task its own directory (`.factory/worktrees/<task-id>`) and branch (`factory/<task-id>`). If a task fails, your main checkout is untouched. On retries, reusing the same worktree lets the worker iterate on its previous attempt instead of starting from scratch.

## 2. Why Separate Workers from Verification Oracles (and Holdouts)?

If a coding agent both writes the code *and* judges its own success (or can edit the only tests checking its work), it can accidentally or subtly **overfit / reward-hack**—weakening assertions, skipping edge cases, or declaring success after partial fixes.

`factory` splits verification into two tiers run **after** the worker exits:
- **Tier 1 (Repo checks)**: standard project tests (`cargo test`, linters) that the worker can also run locally for fast feedback.
- **Tier 2 (Holdout checks)**: behavioral acceptance tests stored outside the tracked repository tree (`.factory/holdouts/` by default).

To preserve this boundary:
- `ContextAssembler` never injects holdout commands or paths into the worker prompt.
- `CliWorker` explicitly calls `.env_remove("FACTORY_HOLDOUT_DIR")` before spawning any worker process.
- `ShellVerifier` injects `FACTORY_HOLDOUT_DIR` **only** during Tier 2 holdout checks.
- On failure, `VerificationReport::format_feedback` passes back the diagnostic `stdout`/`stderr` so the worker can fix the bug, while omitting the holdout check's command string.

## 3. Why Serialized Rebase + Post-Rebase Re-Verification?

Two parallel tasks can each pass every check against an older `main` commit and still break each other when combined (a **semantic merge conflict**).

`GitIntegrator` defends against this with three safeguards:
1. **Merge lock (`tokio::sync::Mutex`)**: only one task integrates onto `base_branch` at a time.
2. **Rebase onto latest `base_branch`**: forces textual conflicts to surface immediately before touching mainline.
3. **Re-verify after rebase (`reverify_after_rebase = true`)**: runs the entire repo + holdout verification suite on the *rebased tip* before fast-forwarding `main`.

Additionally, before local merge, `GitIntegrator` refuses to touch `main` if tracked files in the main working tree are dirty, preventing silent clobbering of human edits.

## 4. Why Human Gates Default to On

Even with strong automated tests, specs can be underspecified or architectural choices may matter more than passing assertions.

By defaulting `policy.require_approval = true`, `factory` shifts the human role from **writing every line** to **reviewing verified diffs**:
- You never spend review time on code that doesn't compile or fails tests.
- When you spot a design issue, `factory reject --feedback "..."` feeds your critique directly back into the same closed retry loop rather than forcing you to finish the change manually.
- Once you trust your spec quality and holdout coverage for a class of tasks, you can opt in to autonomous merging per task (`--auto-approve`) or per repository (`require_approval = false`).
