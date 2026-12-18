# Software Factory — Agent Guidelines

## Architecture
This repository is a two-crate Rust workspace (edition 2024):
- `crates/factory-core`: reusable library implementing the software factory primitives (`spec`, `config`, `context`, `sandbox`, `worker`, `verifier`, `integrator`, `engine`, `store`, `git`, `model`, `error`).
- `crates/factory-cli`: thin CLI binary (`factory`) using `clap` and `anyhow` that delegates core logic to `factory-core`.

## Coding Conventions
- Keep core business logic and domain structs in `factory-core`, and keep `factory-cli` focused on CLI argument parsing and human/JSON formatting.
- Use `thiserror` (`FactoryError`) in `factory-core` and `anyhow` in `factory-cli`.
- Do NOT add new external crate dependencies unless explicitly requested in the spec.
- Avoid compiler warnings; run `cargo test --offline` to verify your changes compile cleanly and all unit + integration tests pass.
- Add unit or integration tests for every new feature.
