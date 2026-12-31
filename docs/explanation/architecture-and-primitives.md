# Explanation: Architecture & the 9 Primitives

## Why a Software Factory Instead of a Single Coding Agent?

A standalone coding agent helps you edit code inside one interactive session. A **software factory** turns **intent** (user stories and structured specs) into **verified, integrated software** as a repeatable, closed-loop pipeline:

- Tasks are **durable** (persisted in SQLite, recoverable after crashes, scheduled by a dependency DAG).
- Execution is **isolated** (parallel workers edit separate git worktrees in your OS cache dir, never colliding on your working copy or cluttering the repo).
- Judgment is **independent** (verification runs *after* the worker exits, including hidden holdout tests—optionally mounted via RAII overlays—that the worker can never inspect or alter).
- Convergence is **serialized** (changes rebase onto the latest mainline and re-verify before merging, using natural Conventional Commits).

## Workspace Structure

The repository is split into two Rust crates (edition 2024):

- **`crates/factory-core`** — Reusable library owning all domain types, traits, SQLite persistence, intake/detection engines, self-updater, and default adapters. Uses typed `FactoryError` (`thiserror`).
- **`crates/factory-cli`** — Thin CLI binary (`factory`) built with `clap` and `anyhow` that handles argument parsing, interactive prompts, and human/JSON formatting while delegating orchestration to `factory-core`.

## How the 9 Primitives Map to Code

| # | Primitive | Role | Trait / Type | File |
|---|---|---|---|---|
| 1 | **Intake & Specification** | Story → spec + holdout synthesis, YAML/TOML spec parsing, ID validation | `IntakePlan`, `WorkSpec`, `WorkItem`, `validate_task_id` | `crates/factory-core/src/intake.rs`, `spec.rs`, `model.rs` |
| 2 | **Context & Memory** | Curated repo steering + personal `steering.md` + spec + retry feedback | `ContextAssembler` | `crates/factory-core/src/context.rs` |
| 3 | **Sandbox & Storage** | Zero-footprint XDG data/cache split + isolated git worktrees | `Sandbox` trait, `GitWorktreeSandbox`, `RepoPaths` | `crates/factory-core/src/sandbox.rs`, `paths.rs` |
| 4 | **Worker** | Coding loop inside a sandbox with auto-detection & process-tree timeouts | `Worker` trait, `CliWorker`, `detect_installed_workers` | `crates/factory-core/src/worker.rs`, `process.rs`, `detect.rs` |
| 5 | **Verification Oracle** | Independent checks (repo + hidden holdouts + RAII `overlay_files`) | `Verifier` trait, `ShellVerifier`, `HoldoutOverlay` | `crates/factory-core/src/verifier.rs`, `process.rs` |
| 6 | **Orchestrator** | State machine, validated DAG, atomic claiming, watch lock, retries | `FactoryEngine`, `SqliteStore` | `crates/factory-core/src/engine.rs`, `store.rs` |
| 7 | **Integrator** | Rebase, post-rebase re-verify, Conventional Commits, branch or merge | `Integrator` trait, `GitIntegrator`, `format_conventional_commit` | `crates/factory-core/src/integrator.rs`, `git.rs` |
| 8 | **Governance & Human Gates** | Policy checkpoints (`approve` / `reject`) | `PolicySettings` | `crates/factory-core/src/config.rs`, `engine.rs` |
| 9 | **Telemetry & Ops** | Event ledger, live listeners, `doctor`, local/global `clean`, self-`update` | `FactoryEvent`, `DoctorReport`, `CleanReport`, `UpdateReport` | `crates/factory-core/src/store.rs`, `doctor.rs`, `clean.rs`, `update.rs` |

## The Closed Execution Loop

```text
Raw User Story (file / prompt / stdin)
  │
  ▼  factory intake (optional — or `factory add <spec.md>`)
Intake Agent  ──► scans repo, clarifies ambiguity, writes hidden holdouts & enqueues DAG
  │
  ▼
FactoryEngine + SqliteStore   ◄── DAG scheduling, concurrency cap, attempt budget, TTL retention
  │
  ├─► 1. Sandbox::prepare()         Creates/reuses worktree in <cache_dir> on feat/<id>
  ├─► 2. ContextAssembler           Combines AGENTS.md + personal steering.md + spec + feedback
  ├─► 3. Worker::execute()          Spawns agy / claude / codex / gemini / shell with timeout
  ├─► 4. git::commit_all_if_dirty() Snapshots worker edits with a Conventional Commit message
  ├─► 5. Verifier::verify()         Tier 1 repo checks + Tier 2 hidden holdouts (with RAII overlays)
  │        └─ fail & attempts left ─► stores trimmed diagnostics in last_feedback & loops to (1)
  ├─► 6. Human Gate (optional)      Pauses at awaiting_approval for approve / reject --feedback
  └─► 7. Integrator::integrate()    Serializes merge lock → rebase → re-verify → branch/merge → cleanup
```

## Extensibility via Traits

Because `Sandbox`, `Worker`, `Verifier`, and `Integrator` are async traits injected into `FactoryEngine`, future upgrades plug in without rewriting orchestration logic:

- A **Docker / micro-VM sandbox** implements `Sandbox` alongside `GitWorktreeSandbox`.
- A **native LLM API worker** implements `Worker` alongside `CliWorker`.
- A **GitHub PR / merge-queue integrator** implements `Integrator` alongside `GitIntegrator`.
- **Digital twin or container-based evaluators** implement `Verifier` alongside `ShellVerifier`.
