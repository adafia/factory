# Software Factory Documentation

Welcome to the **`factory`** documentation, organized with the **[Diátaxis](https://diataxis.fr/)** framework so you can jump straight to what you need.

## Where to Start

| If you want to… | Section | Purpose |
|---|---|---|
| **Learn by doing** (step-by-step) | **[Tutorials](#tutorials)** | Hands-on lessons to build your mental model |
| **Solve a specific problem** | **[How-To Guides](#how-to-guides)** | Focused recipes for common workflows |
| **Look up exact syntax & options** | **[Reference](#reference)** | Complete CLI, config, spec, and state specs |
| **Understand why it's built this way** | **[Explanation](#explanation)** | Architecture, primitives, and trust boundaries |

> **Catching up on this repository right now?**
> Start with **[Architecture & Primitives](explanation/architecture-and-primitives.md)** (5-minute overview of the codebase), then follow **[Dogfooding `factory` on Itself with `agy`](tutorials/dogfooding-with-agy.md)** to inspect and approve the `add-doctor` task currently paused at the human gate.

---

## Tutorials

*Learning-oriented, hands-on walkthroughs.*

- [Your First Software Factory Run](tutorials/first-task.md) — Run a complete spec → sandbox → worker → verifier → human gate → merge cycle on a throwaway repo with zero LLM cost.
- [Dogfooding `factory` on Itself with `agy`](tutorials/dogfooding-with-agy.md) — See how this repository uses `factory` + `agy` to build new features onto itself.

## How-To Guides

*Goal-oriented recipes for everyday tasks.*

- [Write Specs, Dependencies, and Holdout Checks](how-to/write-specs-and-holdouts.md)
- [Configure Workers (`agy`, `claude`, `codex`, `gemini`, `shell`)](how-to/configure-workers.md)
- [Operate Human Gates, Retries, and the Watch Daemon](how-to/operate-human-gates-and-watch.md)

## Reference

*Information-oriented technical lookup.*

- [CLI Command Reference](reference/cli.md)
- [Configuration (`factory.toml`) & Spec Format Reference](reference/configuration.md)
- [State Machine, Events & On-Disk Storage](reference/state-machine-and-storage.md)

## Explanation

*Understanding-oriented conceptual guides.*

- [Architecture & the 9 Primitives](explanation/architecture-and-primitives.md)
- [Isolation, Holdouts & Trust Boundaries](explanation/isolation-and-trust-boundaries.md)
