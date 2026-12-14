//! Child-process execution for command hooks: allow-listed environment, bounded pipes, timeout, and process-group
//! teardown so no grandchild survives a timeout, cancellation, or dropped future.

use super::protocol::RawOutput;

/// Outcome of executing one hook child process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProcessOutcome {
    /// Child exited normally with an exit code (stdout/stderr captured).
    Finished(RawOutput),
    /// Run cancellation token fired while the hook was running; its process group was stopped.
    Cancelled,
}

#[cfg(unix)]
pub(super) use unix::{run, run_with_limit};

#[cfg(not(unix))]
pub(super) use other::{run, run_with_limit};

#[cfg(unix)]
mod unix {
    use std::io;
    use std::mem;
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::{ExitStatus, Stdio};
    use std::time::Duration;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
    use tokio::time::{Instant, sleep, sleep_until};
    use tokio_util::sync::CancellationToken;

    use super::ProcessOutcome;
    use crate::hooks::protocol::RawOutput;
    use crate::hooks::types::{
        HookFailure, HookFailureKind, HookSpec, OUTPUT_MAX_BYTES, SHUTDOWN_GRACE,
    };
    use crate::tools::ShellEnv;

    /// Interval between group-emptiness probes during graceful shutdown after the leader exited.
    // PIN(2026-12-14): design value; 20 ms polls at most 25 times within the 500 ms `SHUTDOWN_GRACE`.
    const GROUP_POLL_MS: u64 = 20;

    /// Stack read buffer size when draining hook stdout/stderr pipes.
    // PIN(2026-12-14): design value; 4 KiB matches one OS page and keeps future stack small.
    const PIPE_CHUNK: usize = 4096;

    /// Owns the hook's process group; sends `SIGKILL` to the entire group on drop unless released after the group is
    /// confirmed empty.
    struct ProcessGroup {
        state: GroupState,
    }

    enum GroupState {
        Running(Pid),
        Released,
    }

    impl ProcessGroup {
        const fn running(pgid: Pid) -> Self {
            Self {
                state: GroupState::Running(pgid),
            }
        }

        fn terminate(&self) {
            if let GroupState::Running(pgid) = self.state {
                // R4 reason: ESRCH means every process in the group has already exited.
                killpg(pgid, Signal::SIGTERM).ok();
            }
        }

        fn kill(&mut self) {
            if let GroupState::Running(pgid) = mem::replace(&mut self.state, GroupState::Released) {
                // R4 reason: ESRCH means every process in the group has already exited.
                killpg(pgid, Signal::SIGKILL).ok();
            }
        }

        fn is_empty(&mut self) -> bool {
            match self.state {
                GroupState::Running(pgid) => {
                    if killpg(pgid, None) == Err(Errno::ESRCH) {
                        self.state = GroupState::Released;
                        true
                    } else {
                        false
                    }
                }
                GroupState::Released => true,
            }
        }
    }

    impl Drop for ProcessGroup {
        fn drop(&mut self) {
            self.kill();
        }
    }

    /// Runs `spec` in `work_folder` with `shell_env` + `spec.env()`, passing `payload` on stdin and capturing bounded
    /// stdout and stderr under `spec.timeout()` and `cancel`.
    ///
    /// # Cancel safety
    ///
    /// Dropping the returned future drops [`ProcessGroup`], which immediately sends `SIGKILL` to the entire process
    /// group, leaving no orphan child or grandchild.
    pub(in crate::hooks) async fn run(
        spec: &HookSpec,
        work_folder: &Path,
        shell_env: &ShellEnv,
        payload: &[u8],
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, HookFailure> {
        run_with_limit(
            spec,
            work_folder,
            shell_env,
            payload,
            OUTPUT_MAX_BYTES,
            cancel,
        )
        .await
    }

    /// Like [`run`], with a caller-chosen stdout capture bound (used by `post_tool` result filters).
    pub(in crate::hooks) async fn run_with_limit(
        spec: &HookSpec,
        work_folder: &Path,
        shell_env: &ShellEnv,
        payload: &[u8],
        max_stdout: usize,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, HookFailure> {
        if cancel.is_cancelled() {
            return Ok(ProcessOutcome::Cancelled);
        }
        let Some((program, args)) = spec.command().split_first() else {
            return Err(HookFailure::new(
                HookFailureKind::SpawnFailed,
                "hook command is empty",
            ));
        };
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(work_folder)
            .env_clear()
            .envs(shell_env.vars())
            .envs(spec.env().iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);

        let mut child = command.spawn().map_err(|error| {
            HookFailure::new(
                HookFailureKind::SpawnFailed,
                format!("cannot start `{program}`: {error}"),
            )
        })?;
        let pid = child.id().ok_or_else(|| {
            HookFailure::new(
                HookFailureKind::SpawnFailed,
                format!("`{program}` exited before its process id could be read"),
            )
        })?;
        let group_id = Pid::from_raw(i32::try_from(pid).map_err(|_| {
            HookFailure::new(
                HookFailureKind::SpawnFailed,
                format!("process id {pid} does not fit i32"),
            )
        })?);
        let mut group = ProcessGroup::running(group_id);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let deadline = Instant::now() + Duration::from_millis(spec.timeout().get());

        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                shutdown_group(&mut child, &mut group).await;
                return Ok(ProcessOutcome::Cancelled);
            }
            () = sleep_until(deadline) => {
                shutdown_group(&mut child, &mut group).await;
                return Err(HookFailure::new(
                    HookFailureKind::Timeout,
                    format!("timed out after {}", format_timeout(spec.timeout().get())),
                ));
            }
            result = drive_child(&mut child, stdin, stdout, stderr, payload, max_stdout) => result,
        };

        // Ensure no background grandchild left in the process group outlives the hook.
        if !group.is_empty() {
            group.kill();
        }
        let (status, (out_bytes, out_truncated), err_bytes) = outcome?;
        if let Some(signal) = status.signal() {
            return Err(HookFailure::new(
                HookFailureKind::Signaled,
                format!("terminated by signal {signal}"),
            ));
        }
        let code = status.code().unwrap_or(1);
        Ok(ProcessOutcome::Finished(RawOutput {
            code,
            stdout: out_bytes,
            stdout_truncated: out_truncated,
            stdout_limit: max_stdout,
            stderr: err_bytes,
        }))
    }

    /// Writes stdin, reads bounded stdout and stderr concurrently, and waits for `child` to exit.
    async fn drive_child(
        child: &mut Child,
        stdin: Option<ChildStdin>,
        stdout: Option<ChildStdout>,
        stderr: Option<ChildStderr>,
        payload: &[u8],
        max_stdout: usize,
    ) -> Result<(ExitStatus, (Vec<u8>, bool), Vec<u8>), HookFailure> {
        let write_fut = write_stdin(stdin, payload);
        let out_fut = read_bounded(stdout, max_stdout);
        let err_fut = read_bounded(stderr, OUTPUT_MAX_BYTES);
        let wait_fut = child.wait();
        let (write_res, out_res, err_res, wait_res) =
            tokio::join!(write_fut, out_fut, err_fut, wait_fut);
        write_res
            .map_err(|error| HookFailure::new(HookFailureKind::Io, format!("stdin: {error}")))?;
        let out = out_res
            .map_err(|error| HookFailure::new(HookFailureKind::Io, format!("stdout: {error}")))?;
        let (err, _) = err_res
            .map_err(|error| HookFailure::new(HookFailureKind::Io, format!("stderr: {error}")))?;
        let status = wait_res
            .map_err(|error| HookFailure::new(HookFailureKind::Io, format!("wait: {error}")))?;
        Ok((status, out, err))
    }

    /// Sends `SIGTERM` to `group`, waits up to [`SHUTDOWN_GRACE`] for the leader and all grandchildren to leave the
    /// group, then sends `SIGKILL` and reaps the leader.
    async fn shutdown_group(child: &mut Child, group: &mut ProcessGroup) {
        group.terminate();
        let grace_end = Instant::now() + Duration::from_millis(SHUTDOWN_GRACE.get());
        let leader_done = tokio::select! {
            _ = child.wait() => true,
            () = sleep_until(grace_end) => false,
        };
        if leader_done {
            while !group.is_empty() && Instant::now() < grace_end {
                sleep(Duration::from_millis(GROUP_POLL_MS)).await;
            }
            if !group.is_empty() {
                group.kill();
            }
        } else {
            group.kill();
            // Reap the leader after SIGKILL so no zombie remains.
            drop(
                tokio::time::timeout(Duration::from_millis(SHUTDOWN_GRACE.get()), child.wait())
                    .await,
            );
        }
    }

    /// Formats a hook timeout in milliseconds as human-readable seconds (`10 s`, `1.5 s`, `0.2 s`).
    fn format_timeout(ms: u64) -> String {
        if ms.is_multiple_of(1_000) {
            format!("{} s", ms / 1_000)
        } else {
            let tenths = (ms + 50) / 100;
            if tenths == 0 {
                "0.1 s".to_owned()
            } else if tenths.is_multiple_of(10) {
                format!("{} s", tenths / 10)
            } else {
                format!("{}.{} s", tenths / 10, tenths % 10)
            }
        }
    }

    /// Writes `payload` to `stdin` and closes it; ignores `BrokenPipe` when a hook exits without reading stdin.
    async fn write_stdin(stdin: Option<ChildStdin>, payload: &[u8]) -> io::Result<()> {
        let Some(mut pipe) = stdin else {
            return Ok(());
        };
        match pipe.write_all(payload).await {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(error) => return Err(error),
        }
        match pipe.shutdown().await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Reads all bytes from `pipe`, retaining up to `limit` and draining the rest so the child does not stall on a full
    /// pipe buffer.
    async fn read_bounded<R: AsyncRead + Unpin>(
        pipe: Option<R>,
        limit: usize,
    ) -> io::Result<(Vec<u8>, bool)> {
        let Some(mut pipe) = pipe else {
            return Ok((Vec::new(), false));
        };
        let mut kept = Vec::new();
        let mut truncated = false;
        let mut buf = [0_u8; PIPE_CHUNK];
        loop {
            let n = pipe.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let slice = buf.get(..n).unwrap_or(&[]);
            if kept.len() < limit {
                let take = (limit - kept.len()).min(slice.len());
                kept.extend_from_slice(slice.get(..take).unwrap_or(&[]));
                if take < slice.len() {
                    truncated = true;
                }
            } else {
                truncated = true;
            }
        }
        Ok((kept, truncated))
    }
}

#[cfg(not(unix))]
mod other {
    use std::path::Path;

    use tokio_util::sync::CancellationToken;

    use super::ProcessOutcome;
    use crate::hooks::types::{HookFailure, HookFailureKind, HookSpec};
    use crate::tools::ShellEnv;

    pub(in crate::hooks) async fn run(
        spec: &HookSpec,
        work_folder: &Path,
        shell_env: &ShellEnv,
        payload: &[u8],
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, HookFailure> {
        run_with_limit(spec, work_folder, shell_env, payload, 0, cancel).await
    }

    pub(in crate::hooks) async fn run_with_limit(
        _spec: &HookSpec,
        _work_folder: &Path,
        _shell_env: &ShellEnv,
        _payload: &[u8],
        _max_stdout: usize,
        _cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, HookFailure> {
        Err(HookFailure::new(
            HookFailureKind::Unsupported,
            "command hooks require Unix process groups",
        ))
    }
}
