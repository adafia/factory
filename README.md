# Software Factory (`factory`)

A local-first, Rust-powered agentic software factory that turns structured specs into verified, integrated git changes.

## Documentation (Diátaxis)

Full documentation is organized in [`docs/`](docs/README.md):

- **Tutorials**: [Your First Run](docs/tutorials/first-task.md) · [Dogfooding with `agy`](docs/tutorials/dogfooding-with-agy.md)
- **How-To Guides**: [Specs & Holdouts](docs/how-to/write-specs-and-holdouts.md) · [Configure Workers](docs/how-to/configure-workers.md) · [Human Gates & Watch](docs/how-to/operate-human-gates-and-watch.md)
- **Reference**: [CLI Commands](docs/reference/cli.md) · [Configuration & Specs](docs/reference/configuration.md) · [State Machine & Storage](docs/reference/state-machine-and-storage.md)
- **Explanation**: [Architecture & 9 Primitives](docs/explanation/architecture-and-primitives.md) · [Isolation & Trust Boundaries](docs/explanation/isolation-and-trust-boundaries.md)

## Primitives

| Primitive | Module | Role |
|---|---|---|
| **Specification (Intent)** | `factory_core::spec` | Markdown (`+++` TOML frontmatter) or TOML task specs with acceptance criteria, budgets, and dependencies |
| **Context & Memory** | `factory_core::context` | Assembles repo steering files (`AGENTS.md`, `CLAUDE.md`), task spec, and prior verifier/human feedback (never leaks holdouts) |
| **Sandbox** | `factory_core::sandbox` | `Sandbox` trait + `GitWorktreeSandbox` for isolated per-task git worktrees & branches |
| **Worker** | `factory_core::worker` | `Worker` trait + `CliWorker` adapters for `agy`, `claude`, `codex`, `gemini`, and custom `shell` commands |
| **Verification Oracle** | `factory_core::verifier` | `Verifier` trait + `ShellVerifier` running repo checks + hidden holdout checks (`$FACTORY_HOLDOUT_DIR`) |
| **Orchestrator** | `factory_core::engine` & `store` | Durable SQLite state machine, dependency DAG scheduling, bounded concurrency, retries, crash recovery |
| **Integrator** | `factory_core::integrator` | `Integrator` trait + `GitIntegrator` with serialized rebase, post-rebase re-verification, and local merge or branch-only mode |
| **Human Gates** | `factory_core::config::PolicySettings` | Pause at `AwaitingApproval` for `approve` / `reject --feedback`, or run fully autonomous |
| **Telemetry** | `factory_core::store` | Append-only event ledger, per-attempt reports, and raw worker logs under `.factory/logs/` |

## Quickstart

```bash
# Build the CLI
cargo build --release

# Initialize inside any git repo
factory init

# Add a task from a spec file (or inline flags)
factory add --title "Add health endpoint" --prompt "Add GET /health returning 200 OK"

# Run one task or drain the queue in parallel
factory run
factory run --concurrency 2

# Or run as a continuous daemon
factory watch --concurrency 2

# Inspect status, diffs, logs, and human gate actions
factory status
factory inspect <task-id>
factory diff <task-id>
factory logs <task-id>
factory approve <task-id>
factory reject <task-id> --feedback "Handle empty input edge case"
```

## Spec Format (`spec.md`)

```markdown
+++
id = "add-health-endpoint"
title = "Add /health endpoint"
depends_on = []
max_attempts = 3
acceptance_criteria = [
  "GET /health returns 200 OK",
  "Covered by unit tests"
]

[[holdout_checks]]
name = "acceptance-health"
command = "sh $FACTORY_HOLDOUT_DIR/check_health.sh"
+++

Implement a lightweight `/health` endpoint returning JSON `{"status":"ok"}`.
```
