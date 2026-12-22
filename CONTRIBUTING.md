# Contributing to Software Factory (`factory`)

Thanks for your interest in contributing! This repository uses a two-crate Rust workspace (edition 2024):

- `crates/factory-core`: reusable library implementing the factory primitives, SQLite store, and orchestration engine (`thiserror` / `FactoryError`).
- `crates/factory-cli`: thin CLI binary (`factory`) using `clap` and `anyhow`.

## Development Checks

Before opening a pull request, please verify:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

## Guidelines

- Keep core business logic and domain structs in `factory-core`; keep `factory-cli` focused on argument parsing and human/JSON formatting.
- Avoid adding new external crate dependencies unless clearly justified.
- Add unit or integration tests for every new feature or bug fix.
- Update the relevant Diátaxis docs under `docs/` when changing CLI commands, `factory.toml` schema, or runtime behavior.
