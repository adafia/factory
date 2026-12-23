use std::io;
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

#[cfg(unix)]
const TERM_GRACE_PERIOD: Duration = Duration::from_millis(200);
#[cfg(unix)]
const PGID_POLL_INTERVAL: Duration = Duration::from_millis(10);
#[cfg(unix)]
const KILL_SETTLE_TIMEOUT: Duration = Duration::from_millis(500);

/// Result of running a subprocess with a timeout and process-group cleanup.
#[derive(Debug)]
pub enum CommandRunOutcome {
    Completed(Output),
    TimedOut,
}

/// Builds a platform-native shell command (`sh -c` on Unix, `cmd /C` on Windows).
pub fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").raw_arg(command);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

/// Spawns `cmd` in its own Unix process group (`pgid == child.id()`), concurrently drains
/// stdout and stderr to prevent pipe deadlocks, and terminates the entire process group
/// (SIGTERM -> brief grace period -> SIGKILL) if `timeout` elapses.
pub async fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> io::Result<CommandRunOutcome> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(unix)]
    {
        cmd.process_group(0);
    }

    let mut child = cmd.spawn()?;
    let child_pid = child.id();
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();
    let mut child_status = None;

    let wait_result = tokio::time::timeout(timeout, async {
        let status_fut = async {
            let status = child.wait().await?;
            child_status = Some(status);
            io::Result::Ok(())
        };
        let stdout_fut = async {
            if let Some(ref mut pipe) = stdout_pipe {
                pipe.read_to_end(&mut stdout_buf).await?;
            }
            io::Result::Ok(())
        };
        let stderr_fut = async {
            if let Some(ref mut pipe) = stderr_pipe {
                pipe.read_to_end(&mut stderr_buf).await?;
            }
            io::Result::Ok(())
        };

        tokio::try_join!(status_fut, stdout_fut, stderr_fut)?;
        io::Result::Ok(())
    })
    .await;

    match wait_result {
        Ok(Ok(())) => {
            let status = child_status.expect("child.wait() completed successfully");
            Ok(CommandRunOutcome::Completed(Output {
                status,
                stdout: stdout_buf,
                stderr: stderr_buf,
            }))
        }
        Ok(Err(e)) => {
            drop(stdout_pipe);
            drop(stderr_pipe);
            terminate_process_group(&mut child, child_pid, child_status.is_some()).await;
            Err(e)
        }
        Err(_) => {
            drop(stdout_pipe);
            drop(stderr_pipe);
            terminate_process_group(&mut child, child_pid, child_status.is_some()).await;
            Ok(CommandRunOutcome::TimedOut)
        }
    }
}

#[cfg(unix)]
async fn terminate_process_group(child: &mut Child, child_pid: Option<u32>, already_reaped: bool) {
    let pgid = child_pid.filter(|&pid| pid > 0);
    let mut reaped = already_reaped;

    // 1. Send SIGTERM to the entire process group (-pgid)
    if let Some(pgid) = pgid {
        send_signal_to_group(pgid, "TERM").await;
    }

    // 2. Wait briefly (~200ms) for graceful exit
    let deadline = tokio::time::Instant::now() + TERM_GRACE_PERIOD;
    if !reaped {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if tokio::time::timeout(remaining, child.wait()).await.is_ok() {
            reaped = true;
        }
    }

    if let Some(pgid) = pgid {
        // If the direct child exited early, give remaining grandchildren up to the rest of
        // the grace period to exit cleanly before escalating to SIGKILL.
        while process_group_alive(pgid).await {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            tokio::time::sleep(PGID_POLL_INTERVAL.min(deadline - now)).await;
        }

        // 3. Escalate to SIGKILL for any surviving processes in the process group
        if !reaped || process_group_alive(pgid).await {
            send_signal_to_group(pgid, "KILL").await;
        }
    }

    // 4. Ensure direct child is killed and reaped cleanly
    if !reaped {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    // 5. Wait briefly for the kernel to finish tearing down SIGKILL'd group members
    if let Some(pgid) = pgid {
        let settle_deadline = tokio::time::Instant::now() + KILL_SETTLE_TIMEOUT;
        while process_group_alive(pgid).await {
            let now = tokio::time::Instant::now();
            if now >= settle_deadline {
                break;
            }
            tokio::time::sleep(PGID_POLL_INTERVAL.min(settle_deadline - now)).await;
        }
    }
}

#[cfg(windows)]
async fn terminate_process_group(child: &mut Child, child_pid: Option<u32>, already_reaped: bool) {
    // Terminate the entire process tree (child + grandchildren) via taskkill /T /F.
    if let Some(pid) = child_pid.filter(|&pid| pid > 0) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    if !already_reaped {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

#[cfg(all(not(unix), not(windows)))]
async fn terminate_process_group(child: &mut Child, _child_pid: Option<u32>, already_reaped: bool) {
    if !already_reaped {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
}

#[cfg(unix)]
async fn send_signal_to_group(pgid: u32, signal: &str) {
    let _ = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg(format!("-{pgid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(unix)]
async fn process_group_alive(pgid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(format!("-{pgid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn is_pid_alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|status| status.success())
            .unwrap_or(false)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn drains_large_concurrent_stdout_and_stderr_without_deadlock() {
        // Produce >256 KiB on both stdout and stderr concurrently (exceeding typical 64 KiB pipe buffers)
        let script = r#"
awk 'BEGIN { for (i = 0; i < 4000; i++) { printf "stdout-line-%060d\n", i; printf "stderr-line-%060d\n", i > "/dev/stderr" } }'
"#;
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);

        let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(10))
            .await
            .expect("command should run");

        match outcome {
            CommandRunOutcome::Completed(output) => {
                assert!(output.status.success());
                assert!(
                    output.stdout.len() > 256 * 1024,
                    "expected >256 KiB stdout, got {}",
                    output.stdout.len()
                );
                assert!(
                    output.stderr.len() > 256 * 1024,
                    "expected >256 KiB stderr, got {}",
                    output.stderr.len()
                );
            }
            CommandRunOutcome::TimedOut => panic!("command should not have timed out"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_escalates_to_sigkill_for_sigterm_ignoring_grandchild() {
        let dir = tempfile::TempDir::new().unwrap();
        let pid_file = dir.path().join("stubborn.pid");

        let script = format!(
            "trap '' TERM; (trap '' TERM; exec sleep 60) & pid=$!; echo \"$pid\" > '{}'; wait",
            pid_file.display()
        );

        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);

        let outcome = run_command_with_timeout(&mut cmd, Duration::from_secs(1))
            .await
            .expect("command should spawn");

        assert!(matches!(outcome, CommandRunOutcome::TimedOut));

        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("grandchild pid file should exist")
            .trim()
            .parse()
            .expect("pid should be a valid u32");

        let alive = is_pid_alive(pid);
        if alive {
            let _ = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .status();
        }
        assert!(
            !alive,
            "grandchild PID {pid} ignoring SIGTERM should have been killed via SIGKILL"
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_shell_command_completes_and_times_out_cleanly() {
        let mut ok_cmd = shell_command("echo hello");
        let outcome = run_command_with_timeout(&mut ok_cmd, Duration::from_secs(10))
            .await
            .expect("cmd should run");
        match outcome {
            CommandRunOutcome::Completed(output) => {
                assert!(output.status.success());
                assert!(
                    String::from_utf8_lossy(&output.stdout)
                        .to_ascii_lowercase()
                        .contains("hello")
                );
            }
            CommandRunOutcome::TimedOut => panic!("simple echo command should not time out"),
        }

        let mut hang_cmd = shell_command("ping -n 30 127.0.0.1 >nul");
        let timed_out = run_command_with_timeout(&mut hang_cmd, Duration::from_secs(1))
            .await
            .expect("hanging cmd should spawn");
        assert!(matches!(timed_out, CommandRunOutcome::TimedOut));
    }
}
