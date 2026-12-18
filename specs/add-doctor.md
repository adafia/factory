+++
id = "add-doctor"
title = "Add `factory doctor` preflight diagnostics command"
max_attempts = 3
timeout_secs = 600
acceptance_criteria = [
  "Implements a structured DoctorReport and preflight runner in factory-core",
  "Checks: git repository & working tree, factory.toml validity, base branch existence, SQLite state store accessibility, and configured default worker binary availability on PATH",
  "Adds `factory doctor [--json]` subcommand to factory-cli",
  "Prints a readable status report by default and structured JSON when `--json` is passed",
  "Exits with code 0 when all checks pass and non-zero when any required check fails",
  "Includes unit and/or integration tests covering both healthy and failing diagnostics"
]

[[holdout_checks]]
name = "doctor-acceptance"
command = "sh \"$FACTORY_HOLDOUT_DIR/check_doctor.sh\""
timeout_secs = 300
+++

Add a `factory doctor` preflight diagnostics command so users can verify their repository and local environment are ready before running tasks.

### Requirements

1. **Core diagnostics (`factory-core`)**:
   - Add a `doctor` module (re-exported from `factory_core`) with serializable structs (e.g. `DoctorCheck`, `DoctorStatus`, `DoctorReport`) and a `run_doctor(repo_root: &Path)` async function (or method on `FactoryEngine` / standalone helper so it still works cleanly even if `factory.toml` is missing or broken).
   - Run the following diagnostic checks:
     - **Git repository**: confirms `repo_root` is a valid git repo and reports whether tracked files are clean or dirty.
     - **Configuration**: loads and validates `factory.toml`.
     - **Base branch**: verifies `factory.base_branch` exists in git.
     - **State store**: if `.factory/factory.db` exists, verifies it can be opened/queried; if not yet initialized, emits a `Warn` (not `Fail`).
     - **Default worker**: resolves the default worker profile from `factory.toml` and verifies its executable binary exists on `PATH` (or as a valid executable path).
     - **Verification checks**: reports how many repo/holdout checks are configured (informational/warning if none).
   - Provide a clear `ok` / `passed` boolean on `DoctorReport` that is `false` if any failing check occurred (warnings alone do not fail the report).

2. **CLI integration (`factory-cli`)**:
   - Add `Doctor { #[arg(long)] json: bool }` to `Commands`.
   - In human-readable mode, print each check's status (`PASS` / `WARN` / `FAIL`), name, and details clearly.
   - With `--json`, print pretty-printed JSON of `DoctorReport`.
   - Exit with a non-zero exit code if `!report.passed` (while still printing the report or JSON first).

3. **Tests**:
   - Add tests verifying `run_doctor` passes on a properly initialized temp git repo with a valid worker binary (e.g. `sh`) and fails when the base branch or worker binary is missing.
