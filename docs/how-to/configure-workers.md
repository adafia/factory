# How-To: Configure Workers

`factory` treats coding agents as pluggable subprocesses behind the `Worker` trait. You can configure multiple profiles in `factory.toml` and pick one as the default or override it per task.

## Use a Built-In Coding CLI Worker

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
| `shell` | `sh` | `<command> <args...>` (with template placeholders expanded) |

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

Or on the CLI when enqueueing:

```bash
factory add specs/my-task.md --worker claude
```
