# Explanation: Architecture & the 9 Primitives

## Why a Software Factory Instead of a Single Coding Agent?

A standalone coding agent helps you edit code inside one interactive session. A **software factory** turns **intent** (structured specs) into **verified, integrated software** as a repeatable, closed-loop pipeline:

- Tasks are **durable** (persisted in SQLite, recoverable after crashes, scheduled by a dependency DAG).
- Execution is **isolated** (parallel workers edit separate git worktrees, never colliding on your working copy).
- Judgment is **independent** (verification runs *after* the worker exits, including holdout checks the worker cannot see or alter).
- Convergence is **serialized** (changes rebase onto the latest mainline and re-verify before merging).

## Workspace Structure

The repository is split into two Rust crates (edition 2024):

- **`crates/factory-core`** — Reusable library owning all domain types, traits, SQLite persistence, and default adapters. Uses typed `FactoryError` (`thiserror`).
- **`crates/factory-cli`** — Thin CLI binary (`factory`) built with `clap` and `anyhow` that handles argument parsing and human/JSON formatting while delegating orchestration to `FactoryEngine`.

## How the 9 Primitives Map to Code

| # | Primitive | Role | Trait / Type | File |
|---|---|---|---|---|
| 1 | **Specification (Intent)** | Structured description of *what* must be true + ID validation | `WorkSpec`, `WorkItem`, `validate_task_id` | `crates/factory-core/src/spec.rs`, `model.rs` |
| 2 | **Context & Memory** | Curated steering rules + spec + retry feedback | `ContextAssembler` | `crates/factory-core/src/context.rs` |
| 3 | **Sandbox** | Isolated, reproducible execution environment | `Sandbox` trait, `GitWorktreeSandbox` | `crates/factory-core/src/sandbox.rs` |
| 4 | **Worker** | Coding loop inside a sandbox with process-group timeouts | `Worker` trait, `CliWorker` | `crates/factory-core/src/worker.rs`, `process.rs` |
| 5 | **Verification Oracle** | Independent checks (repo + hidden holdouts) | `Verifier` trait, `ShellVerifier` | `crates/factory-core/src/verifier.rs`, `process.rs` |
| 6 | **Orchestrator** | State machine, validated DAG, atomic claiming, watch lock, retries | `FactoryEngine`, `SqliteStore` | `crates/factory-core/src/engine.rs`, `store.rs` |
| 7 | **Integrator** | Rebase, post-rebase re-verify, mainline merge | `Integrator` trait, `GitIntegrator` | `crates/factory-core/src/integrator.rs` |
| 8 | **Governance & Human Gates** | Policy checkpoints (`approve` / `reject`) | `PolicySettings` | `crates/factory-core/src/config.rs`, `engine.rs` |
| 9 | **Telemetry & Ops** | Event ledger, live listeners, `doctor`, safe `clean` | `FactoryEvent`, `AttemptRecord`, `DoctorReport`, `CleanReport` | `crates/factory-core/src/store.rs`, `doctor.rs`, `clean.rs` |

## The Closed Execution Loop

```text
WorkSpec (specs/*.md or CLI)
  │
  ▼
FactoryEngine + SqliteStore   ◄── DAG scheduling, concurrency cap, attempt budget
  │
  ├─► 1. Sandbox::prepare()         Creates/reuses .factory/worktrees/<id> on factory/<id>
  ├─► 2. ContextAssembler           Combines AGENTS.md + spec + prior failure/review feedback
  ├─► 3. Worker::execute()          Spawns agy / claude / codex / gemini / shell with timeout
  ├─► 4. git::commit_all_if_dirty() Snapshots worker edits into a clean commit
  ├─► 5. Verifier::verify()         Runs Tier 1 (repo checks) + Tier 2 (hidden holdout checks)
  │        └─ fail & attempts left ─► stores trimmed diagnostics in last_feedback & loops to (1)
  ├─► 6. Human Gate (optional)      Pauses at awaiting_approval for approve / reject --feedback
  └─► 7. Integrator::integrate()    Serializes merge lock → rebase → re-verify → merge → cleanup
```

## Extensibility via Traits

Because `Sandbox`, `Worker`, `Verifier`, and `Integrator` are async traits injected into `FactoryEngine`, future upgrades plug in without rewriting orchestration logic:

- A **Docker / micro-VM sandbox** implements `Sandbox` alongside `GitWorktreeSandbox`.
- A **native LLM API worker** implements `Worker` alongside `CliWorker`.
- A **GitHub PR / merge-queue integrator** implements `Integrator` alongside `GitIntegrator`.
- **Digital twin or container-based evaluators** implement `Verifier` alongside `ShellVerifier`.
