+++
id = "process-group-cleanup"
title = "Terminate entire child process groups on worker and verifier timeouts"
max_attempts = 3
timeout_secs = 600
acceptance_criteria = [
  "Spawns worker and verifier subprocesses in their own Unix process group (`process_group(0)`)",
  "On timeout, terminates the entire child process group (SIGTERM followed by brief grace period and SIGKILL) and reaps the child",
  "Works without adding any new external crate dependencies or unsafe blocks",
  "Adds an integration test proving grandchild processes spawned by a timed-out worker or verifier check do not survive after timeout"
]

[[holdout_checks]]
name = "process-group-cleanup-acceptance"
command = "sh \"$FACTORY_HOLDOUT_DIR/check_process_group_cleanup.sh\""
timeout_secs = 300
+++

Currently `CliWorker` and `ShellVerifier` use `Command::output()` with `kill_on_drop(true)`. When a `sh -c` check or CLI worker times out, `kill_on_drop` only kills the direct child PID and can leave grandchild processes (compilers, test servers, subshells) orphaned in the background.

### Requirements

1. **Process-group execution helper (`factory-core`)**:
   - Add a small shared async helper (e.g. in a new `process.rs` module or shared utility in `factory-core`) that spawns a `tokio::process::Command` with stdout/stderr piped:
     - On `#[cfg(unix)]`, configure `cmd.process_group(0)` (via `std::os::unix::process::CommandExt` / `tokio::process::Command::process_group(0)`) so the child leads its own process group (`pgid == child.id()`).
     - Wait for completion with `tokio::time::timeout(timeout, ...)`, concurrently draining stdout and stderr so large outputs cannot deadlock the pipe buffer.
     - If the timeout expires:
       - On Unix, signal the entire process group (`-pid`) with `SIGTERM` (e.g. via `kill -TERM -<pid>`), wait briefly (~200ms) for graceful exit, then send `SIGKILL` (`kill -KILL -<pid>`) and call `child.kill()` / `child.wait()` to reap cleanly.
       - On non-Unix, fall back to `child.kill()` and `child.wait()`.
     - Avoid adding any external crate dependencies and avoid `unsafe` code.

2. **Wire into `CliWorker` and `ShellVerifier`**:
   - Use the new helper in `crates/factory-core/src/worker.rs` (`CliWorker::execute`) and `crates/factory-core/src/verifier.rs` (`ShellVerifier::run_check`).
   - Preserve existing log writing, timeout error reporting (`FactoryError::Timeout` in `CliWorker`, failed `CheckResult` in `ShellVerifier`), and environment variable behavior (including stripping `FACTORY_HOLDOUT_DIR` from workers and repo checks).

3. **Tests**:
   - Add a test where a shell worker (or check) spawns a background grandchild (`sleep 60 & echo $! > grandchild.pid; wait`) with a short timeout (1-2s), and assert that after timeout returns, the grandchild PID is no longer alive!
