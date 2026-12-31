# How-To: Configure Workers

`factory` treats coding agents as pluggable subprocesses behind the `Worker` trait. During `factory init`, `factory` scans `PATH` for installed coding CLIs (`agy`, `claude`, `codex`, `gemini`) and automatically selects the first available one with non-interactive flags.

## Select a Worker During Init

```bash
factory init                 # auto-detects installed CLI (agy, claude, codex, gemini)
factory init --worker claude # explicitly select a worker
```

## Personal Worker Override in Shared Repos (`factory.local.toml`)

If a team commits a shared `factory.toml` at the repo root with `worker.default = "claude"`, you can privately override it to `agy` (or any other profile) without touching the shared config by creating `<data_dir>/repos/<repo-key>/factory.local.toml`:

```toml
[worker]
default = "agy"
```

`factory` automatically deep-merges `factory.local.toml` on top of the repo's `factory.toml`. Run `factory doctor` to confirm the overlay is active.

## Configure Built-In Coding CLI Profiles

Four CLI adapters are built in (`agy`, `claude`, `codex`, `gemini`):

```toml
[worker]
default = "agy"

[worker.profiles.agy]
kind = "agy"
args = ["--dangerously-skip-permissions"]

[worker.profiles.claude]
kind = "claude"
args = ["--dangerously-skip-permissions"]

[worker.profiles.codex]
kind = "codex"

[worker.profiles.gemini]
kind = "gemini"
```

How each `kind` invokes its binary:

| `kind` | Default binary | Generated invocation |
|---|---|---|
| `agy` | `agy` | `agy --disable-slash-commands <args...> -p <prompt>` |
| `claude` | `claude` | `claude <args...> -p <prompt>` |
| `codex` | `codex` | `codex exec <args...> <prompt>` |
| `gemini` | `gemini` | `gemini <args...> -p <prompt>` |
| `shell` | `sh` (Unix) / `cmd` (Windows) | `<command> <args...>` (with template placeholders expanded) |

## Override Binary Path, Environment Variables, or Timeout

```toml
[worker.profiles.agy-fast]
kind = "agy"
command = "/Users/you/.local/bin/agy"
args = ["--dangerously-skip-permissions", "--effort", "medium"]
timeout_secs = 300

[worker.profiles.agy-fast.env]
NO_COLOR = "1"
```

## Write a Custom `shell` Worker

Use `kind = "shell"` to wrap any script, custom agent harness, or deterministic test worker. Arguments support four placeholders: `{prompt}`, `{prompt_file}`, `{worktree}`, and `{task_id}`.

```toml
[worker.profiles.my-agent]
kind = "shell"
command = "sh"
args = ["-c", "my-custom-agent --prompt-file {prompt_file} --dir {worktree}"]
```

Every worker also receives these environment variables automatically:
- `FACTORY_TASK_ID`
- `FACTORY_ATTEMPT`
- `FACTORY_PROMPT_FILE`

(`FACTORY_HOLDOUT_DIR` is always removed from worker environments.)

## Choose a Different Worker Per Task

In a spec's YAML frontmatter:

```yaml
worker: agy-fast
```

Or on the CLI when running `intake` or `add`:

```bash
factory intake stories/auth.md --worker claude
factory add specs/my-task.md --worker claude
```
