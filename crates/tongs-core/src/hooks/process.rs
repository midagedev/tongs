use super::protocol::RawOutput;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProcessOutcome {
    Finished(RawOutput),
    Cancelled,
}

#[cfg(unix)]
pub(super) use unix::{run, run_with_limit};

#[cfg(not(unix))]
pub(super) use other::{run, run_with_limit};

#[cfg(unix)]
mod unix {
    use std::future::Future;
    use std::io;
    use std::mem;
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::process::{ExitStatus, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
    use tokio::process::{Child, ChildStdin, Command};
    use tokio::time::{Instant, sleep, sleep_until, timeout};
    use tokio_util::sync::CancellationToken;

    use super::ProcessOutcome;
    use crate::hooks::protocol::RawOutput;
    use crate::hooks::types::{
        HookEvent, HookFailure, HookFailureKind, HookSpec, OUTPUT_MAX_BYTES, SHUTDOWN_GRACE,
    };
    use crate::tools::ShellEnv;

    // PIN(2026-12-14): design value; 20 ms polls at most 25 times within the 500 ms `SHUTDOWN_GRACE`.
    const GROUP_POLL_MS: u64 = 20;

    // PIN(2026-12-14): design value; 4 KiB matches one OS page and keeps future stack small.
    const PIPE_CHUNK: usize = 4096;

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
                // WHY: ESRCH means every process in the group has already exited.
                killpg(pgid, Signal::SIGTERM).ok();
            }
        }

        fn kill(&mut self) {
            if let GroupState::Running(pgid) = mem::replace(&mut self.state, GroupState::Released) {
                // WHY: ESRCH means every process in the group has already exited.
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
        let mut group = ProcessGroup::running(group_of(&child, program)?);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let deadline = Instant::now() + Duration::from_millis(spec.timeout().get());

        let (spoken, aside) = (AtomicBool::new(false), AtomicBool::new(false));
        let (mut out, mut err) = (
            Captured::up_to(max_stdout, &spoken),
            Captured::up_to(OUTPUT_MAX_BYTES, &aside),
        );
        let mut written = Ok(());
        let status = {
            let pipes = async {
                let ((), (), ()) = tokio::join!(
                    async { written = write_stdin(stdin, payload).await },
                    out.read(stdout),
                    err.read(stderr),
                );
            };
            tokio::pin!(pipes);
            let mut closed = false;
            let status = loop {
                tokio::select! {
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
                    status = child.wait() => break status,
                    () = &mut pipes, if !closed => closed = true,
                }
            };
            // WHY: a process the hook left behind can hold its pipes open. A hook that has spoken, or failed, has answered all
            // the same; for one that has said nothing, that process may have the verdict yet to print.
            closed = closed || closes(pipes.as_mut()).await;
            if !closed {
                let passed = status.as_ref().is_ok_and(ExitStatus::success);
                let asked = !matches!(spec.event(), HookEvent::SessionEnd | HookEvent::Notify);
                if asked && passed && !spoken.load(Ordering::Relaxed) {
                    let heard = last_words(pipes.as_mut(), deadline, cancel).await;
                    closed = heard == LastWords::Closed;
                    if heard == LastWords::Cancelled {
                        shutdown_group(&mut child, &mut group).await;
                        return Ok(ProcessOutcome::Cancelled);
                    }
                    if !closed && !spoken.load(Ordering::Relaxed) {
                        shutdown_group(&mut child, &mut group).await;
                        return Err(never_heard(spec));
                    }
                }
            }
            if !closed {
                if !group.is_empty() {
                    group.kill();
                }
                closes(pipes).await;
            }
            status
        };
        if !group.is_empty() {
            group.kill();
        }
        let status = status.map_err(|error| io_failure("wait", &error))?;
        written.map_err(|error| io_failure("stdin", &error))?;
        let (out_bytes, out_truncated) = out.taken("stdout")?;
        let (err_bytes, _) = err.taken("stderr")?;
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

    fn group_of(child: &Child, program: &str) -> Result<Pid, HookFailure> {
        let pid = child.id().ok_or_else(|| {
            HookFailure::new(
                HookFailureKind::SpawnFailed,
                format!("`{program}` exited before its process id could be read"),
            )
        })?;
        Ok(Pid::from_raw(i32::try_from(pid).map_err(|_| {
            HookFailure::new(
                HookFailureKind::SpawnFailed,
                format!("process id {pid} does not fit i32"),
            )
        })?))
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LastWords {
        Closed,
        TimedOut,
        Cancelled,
    }

    async fn last_words(
        pipes: impl Future<Output = ()>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> LastWords {
        tokio::select! {
            biased;
            () = cancel.cancelled() => LastWords::Cancelled,
            () = pipes => LastWords::Closed,
            () = sleep_until(deadline) => LastWords::TimedOut,
        }
    }

    fn never_heard(spec: &HookSpec) -> HookFailure {
        let limit = format_timeout(spec.timeout().get());
        HookFailure::new(
            HookFailureKind::Timeout,
            format!(
                "ended and said nothing, and a process it left held its output open for {limit}"
            ),
        )
    }

    async fn closes(pipes: impl Future<Output = ()>) -> bool {
        timeout(Duration::from_millis(SHUTDOWN_GRACE.get()), pipes)
            .await
            .is_ok()
    }

    fn io_failure(what: &str, error: &io::Error) -> HookFailure {
        HookFailure::new(HookFailureKind::Io, format!("{what}: {error}"))
    }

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
            drop(timeout(Duration::from_millis(SHUTDOWN_GRACE.get()), child.wait()).await);
        }
    }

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

    struct Captured<'a> {
        kept: Vec<u8>,
        spoken: &'a AtomicBool,
        limit: usize,
        truncated: bool,
        failed: Option<io::Error>,
    }

    impl<'a> Captured<'a> {
        const fn up_to(limit: usize, spoken: &'a AtomicBool) -> Self {
            Self {
                kept: Vec::new(),
                spoken,
                limit,
                truncated: false,
                failed: None,
            }
        }

        async fn read<R: AsyncRead + Unpin>(&mut self, pipe: Option<R>) {
            let Some(mut pipe) = pipe else {
                return;
            };
            let mut buf = [0_u8; PIPE_CHUNK];
            loop {
                match pipe.read(&mut buf).await {
                    Ok(0) => return,
                    Ok(n) => self.keep(buf.get(..n).unwrap_or(&[])),
                    Err(error) => {
                        self.failed = Some(error);
                        return;
                    }
                }
            }
        }

        fn keep(&mut self, slice: &[u8]) {
            let take = self.limit.saturating_sub(self.kept.len()).min(slice.len());
            self.kept
                .extend_from_slice(slice.get(..take).unwrap_or(&[]));
            self.truncated |= take < slice.len();
            if !slice.trim_ascii().is_empty() {
                self.spoken.store(true, Ordering::Relaxed);
            }
        }

        fn taken(self, what: &str) -> Result<(Vec<u8>, bool), HookFailure> {
            match self.failed {
                Some(error) => Err(io_failure(what, &error)),
                None => Ok((self.kept, self.truncated)),
            }
        }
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
