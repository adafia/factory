# Tutorial: Your First Software Factory Run

In this tutorial you will build `factory`, initialize it inside a temporary Git repository in **zero-footprint Private mode**, run a full automated loop using a tiny deterministic shell worker (no API keys or LLM calls required), review the diff at the human gate, and merge the verified change into `main`.

By the end, you will understand how every piece of `factory` fits together in practice.

## Prerequisites

- Rust toolchain (`cargo` / `rustc`) and `git` installed.
- You are in the root of the `factory` repository.

## Step 1: Build the `factory` binary

```bash
cargo build --offline
```

This creates the CLI binary at `./target/debug/factory`. Save its absolute path for convenience:

```bash
FACTORY_BIN="$(pwd)/target/debug/factory"
```

## Step 2: Create a fresh sandbox Git repository

`factory` operates on any Git repository that has at least one commit on its base branch.

```bash
DEMO_REPO="$(mktemp -d)"
cd "$DEMO_REPO"
git init -b main
echo "# Demo" > README.md
git add README.md
git commit -m "chore: initial commit"
```

Notice we don't even need to edit `.gitignore`—in Private mode, `factory` adds **zero files** to your repository.

## Step 3: Initialize the factory

```bash
"$FACTORY_BIN" init
```

`factory init` automatically:
- Detects your base branch (`main`), installed coding CLIs on `PATH`, and project stack.
- Writes your private `factory.toml` and SQLite DB under your OS data directory (`$XDG_DATA_HOME/factory` or native equivalent).
- Stores disposable worktrees and logs under your OS cache directory (`$XDG_CACHE_HOME/factory` or native equivalent).
- Runs `factory doctor` to verify everything is healthy.

Verify the repository working tree is completely untouched:

```bash
git status
```

## Step 4: Configure a simple scripted worker and a check

For this zero-LLM walkthrough, edit the private `factory.toml` path printed by `factory init` (or run `factory init --shared --force` to place a `factory.toml` in the demo repo root) with a deterministic `shell` worker and a repo check:

```bash
cat > factory.toml <<'EOF'
[factory]
base_branch = "main"

[worker]
default = "demo-script"

[worker.profiles.demo-script]
kind = "shell"
command = "sh"
args = ["-c", "echo 'Hello from the software factory!' > hello.txt"]

[[verification.checks]]
name = "hello-exists"
command = "test -s hello.txt"

[integration]
mode = "local_merge"
branch_prefix = "feat/"

[policy]
require_approval = true
EOF

git add factory.toml
git commit -m "chore: add demo factory.toml"
```

*(Note: omitting `state_dir` keeps worktrees and logs in your OS cache dir even in Shared mode, so `.factory/` never appears in the repo.)*

## Step 5: Enqueue a work item

```bash
"$FACTORY_BIN" add \
  --id "create-hello" \
  --title "Create hello.txt" \
  --prompt "Write a greeting to hello.txt"
```

*(In real projects with an AI worker configured, you can skip writing flags or YAML completely by running `factory intake "As a user, ..."`—see [Intake, Specs & Holdouts](../how-to/write-specs-and-holdouts.md).)*

Check the queue:

```bash
"$FACTORY_BIN" status
```

You will see `create-hello` in state `queued` (`0/3` attempts).

## Step 6: Run the factory loop

```bash
"$FACTORY_BIN" run create-hello
```

Watch the live progress lines stream to stderr as `factory` executes:
1. **Sandbox**: creates an isolated git worktree in your OS cache dir on branch `feat/create-hello`.
2. **Context**: assembles the prompt and writes it to the attempt log directory.
3. **Worker**: runs `demo-script` inside the worktree and commits with a clean Conventional Commit (`feat: create hello.txt`).
4. **Verifier**: runs `hello-exists` (`test -s hello.txt`) inside the worktree.
5. **Human Gate**: because `policy.require_approval = true`, the task pauses at `awaiting_approval` instead of merging immediately.

## Step 7: Inspect the result and pass the human gate

Inspect the task timeline, logs, and candidate diff:

```bash
"$FACTORY_BIN" inspect create-hello
"$FACTORY_BIN" logs create-hello
"$FACTORY_BIN" diff create-hello
```

Notice `hello.txt` does **not** exist on `main` yet—it lives strictly on `feat/create-hello`.

Approve the task to trigger integration:

```bash
"$FACTORY_BIN" approve create-hello
```

`factory` rebases `feat/create-hello` onto `main`, re-verifies on the rebased tip, fast-forward merges into `main`, deletes the temporary branch and worktree, and marks the task `done`.

Verify `main` now has the file and a clean Conventional Commit history:

```bash
cat hello.txt
git log --oneline -n 3
```

## Step 8: Clean up your throwaway demo repo

When you remove `$DEMO_REPO`, reclaim its external metadata/cache automatically with global cleanup:

```bash
rm -rf "$DEMO_REPO"
"$FACTORY_BIN" clean --global --prune-missing
```

## What You Learned

You just ran the entire closed loop (`Intent → Sandbox → Context → Worker → Verification → Human Gate → Integrator`). Next, wire up a real coding agent in [Configure Workers](../how-to/configure-workers.md) or turn plain user stories into specs and native holdout tests with `factory intake` in [Write Specs, Dependencies, and Holdout Checks](../how-to/write-specs-and-holdouts.md).
