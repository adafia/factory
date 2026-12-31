# Software Factory (`factory`)

> **Status: Early Alpha (`0.1.0-alpha.1`)** — Actively evolving. CLI flags, `factory.toml` schema, spec frontmatter, and SQLite storage layout may have breaking changes prior to `1.0`.

A local-first, Rust-powered agentic software factory that turns structured specs into verified, integrated Git changes.

## Documentation (Diátaxis)

Full documentation is organized in [`docs/`](docs/README.md):

- **Tutorials**: [Your First Run](docs/tutorials/first-task.md)
- **How-To Guides**: [Specs & Holdouts](docs/how-to/write-specs-and-holdouts.md) · [Configure Workers](docs/how-to/configure-workers.md) · [Human Gates, Watch & Cleanup](docs/how-to/operate-human-gates-and-watch.md)
- **Reference**: [CLI Commands](docs/reference/cli.md) · [Configuration & Specs](docs/reference/configuration.md) · [State Machine & Storage](docs/reference/state-machine-and-storage.md)
- **Explanation**: [Architecture & 9 Primitives](docs/explanation/architecture-and-primitives.md) · [Isolation & Trust Boundaries](docs/explanation/isolation-and-trust-boundaries.md)

## Primitives

| Primitive | Module | Role |
|---|---|---|
| **Specification (Intent)** | `factory_core::spec` | Markdown (`---` YAML frontmatter), YAML, or TOML task specs with strict ID validation, acceptance criteria, budgets, and dependencies |
| **Context & Memory** | `factory_core::context` | Assembles repo steering files (`AGENTS.md`, `CLAUDE.md`), task spec, and prior verifier/human feedback (never leaks holdouts) |
| **Sandbox** | `factory_core::sandbox` | `Sandbox` trait + `GitWorktreeSandbox` for isolated per-task git worktrees & branches |
| **Worker** | `factory_core::worker` & `process` | `Worker` trait + `CliWorker` adapters for `agy`, `claude`, `codex`, `gemini`, and custom `shell` commands with process-group timeout cleanup |
| **Verification Oracle** | `factory_core::verifier` | `Verifier` trait + `ShellVerifier` running repo checks + hidden holdout checks (`$FACTORY_HOLDOUT_DIR`) |
| **Orchestrator** | `factory_core::engine` & `store` | Durable SQLite state machine, validated dependency DAG scheduling, atomic claiming, exclusive watch lockfile, retries, crash recovery |
| **Integrator** | `factory_core::integrator` | `Integrator` trait + `GitIntegrator` with serialized rebase, post-rebase re-verification, and local merge or branch-only mode |
| **Human Gates** | `factory_core::config::PolicySettings` | Pause at `AwaitingApproval` for `approve` / `reject --feedback`, or run fully autonomous |
| **Telemetry & Ops** | `factory_core::store`, `doctor`, `clean` | Append-only event ledger, live stderr progress streaming, preflight `doctor` diagnostics, and safe `clean` housekeeping |

## Quickstart

```bash
# Install from GitHub (requires Rust and Git)
cargo install --git https://github.com/adafia/factory factory-cli

# Or download a prebuilt binary from GitHub Releases (macOS, Linux, Windows)
# and keep it up to date with built-in self-update (verifies SHA-256 & cleans up old binary):
factory update --check
factory update

# Or build from a local clone
cargo build --release

# Initialize inside any git repo (zero-footprint private mode by default; auto-detects worker & stack)
factory init

# Turn a rough user story into structured tasks, acceptance criteria, and hidden holdout tests
factory intake stories/user-auth.md
# or inline:
factory intake "As a user, I want to reset my password via email link"

# Or add a task directly from a spec file / inline flags
factory add --title "Add health endpoint" --prompt "Add GET /health returning 200 OK"

# Run one task or drain the queue in parallel (streams live progress to stderr)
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

# Clean up stale worktrees or terminal task logs safely
factory clean --dry-run
```

## Spec Format (`spec.md`)

```markdown
---
id: add-health-endpoint
title: Add /health endpoint
depends_on: []
max_attempts: 3
acceptance_criteria:
  - GET /health returns 200 OK
  - Covered by unit tests
holdout_checks:
  - name: acceptance-health
    command: sh "$FACTORY_HOLDOUT_DIR/check_health.sh"
---

Implement a lightweight `/health` endpoint returning JSON `{"status":"ok"}`.
```

## Contributing & License

See [CONTRIBUTING.md](CONTRIBUTING.md) for local formatting, linting, and testing guidelines. Licensed under the [MIT License](LICENSE).
