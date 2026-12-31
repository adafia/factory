# Software Factory (`factory`)

> **Status: Early Alpha (`0.1.0-alpha.1`)** — Actively evolving. CLI flags, `factory.toml` schema, spec frontmatter, and SQLite storage layout may have breaking changes prior to `1.0`.

A local-first, Rust-powered agentic software factory that turns user stories and structured specs into verified, integrated Git changes—with **zero footprint** in the target repository by default.

## Highlights

- **Zero-footprint Private mode (default)**: Stores config, SQLite state, specs, and hidden holdouts in your OS data dir (`$XDG_DATA_HOME/factory` or native equivalent) and disposable worktrees/logs in your OS cache dir (`$XDG_CACHE_HOME/factory` or native equivalent)—touching **0 files** in upstream/OSS repositories. Use `factory init --shared` for team-shared repos (with private `factory.local.toml` overrides).
- **Zero-config `factory init`**: Auto-detects installed coding CLIs (`agy`, `claude`, `codex`, `gemini`) and project verification checks (Node/`pnpm`/`yarn`/`bun`/`npm`, Rust, Go, Python/`uv`, Make/Just), plus `--refresh` for greenfield repos.
- **Interactive `factory intake`**: Feed in a plain user story (file, inline text, or stdin) — `factory` scans the repo, asks clarifying questions only if needed, and synthesizes structured tasks + native hidden holdout tests.
- **Clean Git hygiene**: Natural Conventional Commits (`feat: ...`, `fix(...): ...`), isolated Git worktrees, serialized rebase + post-rebase re-verification, and safe global cleanup (`factory clean --global`).

## Documentation (Diátaxis)

Full documentation is organized in [`docs/`](docs/README.md):

- **Tutorials**: [Your First Run](docs/tutorials/first-task.md)
- **How-To Guides**: [Intake, Specs & Holdouts](docs/how-to/write-specs-and-holdouts.md) · [Configure Workers](docs/how-to/configure-workers.md) · [Human Gates, Watch & Cleanup](docs/how-to/operate-human-gates-and-watch.md)
- **Reference**: [CLI Commands](docs/reference/cli.md) · [Configuration & Specs](docs/reference/configuration.md) · [State Machine & Storage](docs/reference/state-machine-and-storage.md)
- **Explanation**: [Architecture & 9 Primitives](docs/explanation/architecture-and-primitives.md) · [Isolation & Trust Boundaries](docs/explanation/isolation-and-trust-boundaries.md)

## Primitives

| Primitive | Module | Role |
|---|---|---|
| **Intake & Specification** | `factory_core::intake`, `spec` | Interactive story → spec + holdout compiler (`factory intake`) plus Markdown (`---` YAML frontmatter), YAML, and TOML specs with strict ID validation |
| **Context & Memory** | `factory_core::context` | Assembles repo steering files (`AGENTS.md`, `CLAUDE.md`), private `steering.md`, task spec, and prior verifier/human feedback (never leaks holdouts) |
| **Sandbox** | `factory_core::sandbox`, `paths` | `Sandbox` trait + `GitWorktreeSandbox` creating isolated worktrees in the OS cache dir with zero repo clutter |
| **Worker** | `factory_core::worker`, `process`, `detect` | `Worker` trait + auto-detected `CliWorker` adapters for `agy`, `claude`, `codex`, `gemini`, and custom `shell` commands with cross-platform process-tree timeout cleanup |
| **Verification Oracle** | `factory_core::verifier` | `Verifier` trait + `ShellVerifier` running repo checks + hidden holdout checks with RAII `overlay_files` for native test runners |
| **Orchestrator** | `factory_core::engine`, `store` | Durable SQLite state machine, validated dependency DAG scheduling, atomic claiming, exclusive watch lockfile, retries, crash recovery |
| **Integrator** | `factory_core::integrator`, `git` | `Integrator` trait + `GitIntegrator` with serialized rebase, post-rebase re-verification, Conventional Commits, and `branch_only` or `local_merge` mode |
| **Human Gates** | `factory_core::config::PolicySettings` | Pause at `AwaitingApproval` for `approve` / `reject --feedback`, or run fully autonomous |
| **Telemetry & Ops** | `factory_core::store`, `doctor`, `clean`, `update` | Append-only event ledger, live stderr progress streaming, `doctor` preflight, local/global `clean` + TTL retention, and SHA-256 verified self-`update` |

## Quickstart

```bash
# Install from GitHub (requires Rust and Git)
cargo install --git https://github.com/adafia/factory factory-cli

# Or download a prebuilt binary from GitHub Releases (macOS, Linux, Windows)
# and keep it up to date with built-in self-update (verifies SHA-256 & cleans up old binary):
factory update --check
factory update

# Initialize inside any git repo (private zero-footprint mode by default; auto-detects worker & stack)
factory init
# (or `factory init --shared` to commit factory.toml in a team repo)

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

# Inspect disk usage & clean up stale worktrees or deleted repos across all projects
factory clean --dry-run
factory clean --global --dry-run
```

## From User Story to Verified Code

Start from a plain Markdown user story—no YAML boilerplate required:

```markdown
# Password Reset

As a user, I want to request a password reset email so I can recover my account
if I forget my password. Reset links should expire quickly and never reveal
whether an email address is registered.
```

Feed it to `factory intake`:

```bash
factory intake stories/password-reset.md --run
```

`factory` inspects your codebase, asks only genuinely ambiguous clarifying questions, synthesizes structured tasks with acceptance criteria and hidden native holdout tests (e.g. Vitest, pytest, Cargo, Go), runs the coding worker in an isolated worktree, verifies independently, and pauses at the human gate for `factory diff` + `factory approve`.

> Want direct manual control over YAML/TOML spec files or custom holdout overlays? See [Intake, Specs & Holdouts](docs/how-to/write-specs-and-holdouts.md).

## Contributing & License

See [CONTRIBUTING.md](CONTRIBUTING.md) for local formatting, linting, and testing guidelines. Licensed under the [MIT License](LICENSE).
