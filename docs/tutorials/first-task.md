# Tutorial: Your First Software Factory Run

In this tutorial you will build `factory`, initialize it inside a temporary Git repository, run a full automated loop using a tiny deterministic shell worker (no API keys or LLM calls required), review the diff at the human gate, and merge the verified change into `main`.

By the end, you will understand how every piece of `factory` fits together in practice.

## Prerequisites

- Rust toolchain (`cargo` / `rustc`) and `git` installed.
- You are in the root of the `software-factory` repository.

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
echo "/.factory" > .gitignore
git add .
git commit -m "Initial commit"
```

## Step 3: Initialize the factory

```bash
"$FACTORY_BIN" init
```

This creates:
- `factory.toml` — repository configuration (auto-detecting `base_branch = "main"`).
- `.factory/` — local state directory (`factory.db`, `worktrees/`, `logs/`, `holdouts/`).

## Step 4: Configure a simple scripted worker and a check

Replace `factory.toml` with a minimal config using a `shell` worker (which writes `hello.txt`) and a repo verification check (which asserts `hello.txt` exists and is non-empty):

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

[policy]
require_approval = true
EOF

git add factory.toml
git commit -m "Add factory.toml"
```

## Step 5: Enqueue a work item

```bash
"$FACTORY_BIN" add \
  --id "create-hello" \
  --title "Create hello.txt" \
  --prompt "Write a greeting to hello.txt"
```

Check the queue:

```bash
"$FACTORY_BIN" status
```

You will see `create-hello` in state `queued` (`0/3` attempts).

## Step 6: Run the factory loop

```bash
"$FACTORY_BIN" run create-hello
```

Watch what happens behind the scenes:
1. **Sandbox**: creates an isolated git worktree at `.factory/worktrees/create-hello` on branch `factory/create-hello`.
2. **Context**: assembles the prompt and writes it to `.factory/logs/create-hello/attempt-1.prompt.md`.
3. **Worker**: runs `demo-script` inside the worktree and auto-commits its changes.
4. **Verifier**: runs `hello-exists` (`test -s hello.txt`) inside the worktree.
5. **Human Gate**: because `policy.require_approval = true`, the task pauses at `awaiting_approval` instead of merging immediately.

## Step 7: Inspect the result and pass the human gate

Inspect the task timeline, logs, and candidate diff:

```bash
"$FACTORY_BIN" inspect create-hello
"$FACTORY_BIN" logs create-hello
"$FACTORY_BIN" diff create-hello
```

Notice `hello.txt` does **not** exist on `main` yet—it lives strictly on `factory/create-hello`.

Approve the task to trigger integration:

```bash
"$FACTORY_BIN" approve create-hello
```

`factory` rebases `factory/create-hello` onto `main`, re-verifies on the rebased tip, fast-forward merges into `main`, deletes the temporary branch and worktree, and marks the task `done`.

Verify `main` now has the file:

```bash
cat hello.txt
git log --oneline -n 3
```

## What You Learned

You just ran the entire closed loop (`Intent → Sandbox → Context → Worker → Verification → Human Gate → Integrator`). Next, wire up a real coding agent in [Configure Workers](../how-to/configure-workers.md) or learn how to write specs with hidden acceptance checks in [Write Specs, Dependencies, and Holdout Checks](../how-to/write-specs-and-holdouts.md).
