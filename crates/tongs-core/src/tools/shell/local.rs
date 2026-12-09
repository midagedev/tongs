//! `LocalExecutor`: a child of this process in its own process group (design §7.4).
//!
//! Output comes through one pipe that both stdout and stderr write to, so the bytes arrive in exactly the order the
//! command wrote them. The group, not just the child, is what ends: a guard kills it when the command is dropped, so a
//! grandchild cannot outlive a cancelled call. No `unsafe` is written here (R1): the pipe is tokio's, the signal is
//! `nix`'s.
//!
//! Unix only for now. Elsewhere `spawn` returns [`ExecError::Unsupported`] by name: ending a process tree on Windows
//! needs a job object, and the crate that wraps one is a dependency this round did not add.

use super::executor::{ExecError, ExecRequest, Executor, RunningCommand};
use crate::tools::seam::{BoxFuture, Millis};

/// Runs commands as children of the host process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalExecutor {
    grace: Millis,
}

/// How long a terminated group has before it is killed.
// PIN(2026-12-09): design value, design §7.5 ("terminate, then kill after a grace period"); two seconds lets a build
// tool remove its lock files and is short beside a model turn.
const DEFAULT_GRACE: Millis = Millis::new(2_000);

impl LocalExecutor {
    /// An executor that gives a terminated group `grace` before the kill.
    #[must_use]
    pub const fn new(grace: Millis) -> Self {
        Self { grace }
    }
}

impl Default for LocalExecutor {
    fn default() -> Self {
        Self::new(DEFAULT_GRACE)
    }
}

impl Executor for LocalExecutor {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        Box::pin(async move { start(request, self.grace) })
    }
}

#[cfg(not(unix))]
fn start(_request: &ExecRequest, _grace: Millis) -> Result<Box<dyn RunningCommand>, ExecError> {
    Err(ExecError::Unsupported {
        platform: "this platform",
        what: "ending a process tree needs a job object",
    })
}

#[cfg(unix)]
use unix::start;

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Stdio};
    use std::time::Duration;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use tokio::io::AsyncReadExt;
    use tokio::net::unix::pipe::{Receiver, pipe};
    use tokio::process::{Child, Command};
    use tokio::time::{Instant, sleep, timeout};

    use super::{BoxFuture, Millis};
    use crate::tools::shell::executor::{
        Event, ExecError, ExecRequest, ExitReport, RunningCommand,
    };

    /// One read from the pipe.
    const READ_CHUNK: usize = 8 * 1024;

    /// How long the pipe is read after the process group is gone: only a process that left the group (`setsid`) can
    /// still hold it open, and waiting longer for it would hang the call.
    // PIN(2026-12-09): design value; a kernel closes every descriptor of a killed group at once, so what is left to read
    // is already in the pipe.
    const DRAIN_WAIT: Duration = Duration::from_millis(300);

    /// How often a terminated group is looked at while it winds down.
    const POLL: Duration = Duration::from_millis(10);

    pub(super) fn start(
        request: &ExecRequest,
        grace: Millis,
    ) -> Result<Box<dyn RunningCommand>, ExecError> {
        let (program, arguments) = request.argv.split_first().ok_or(ExecError::EmptyCommand)?;
        let io = |op| {
            move |error: io::Error| ExecError::Io {
                op,
                kind: error.kind(),
            }
        };
        let (sender, receiver) = pipe().map_err(io("create the output pipe"))?;
        let for_stdout: OwnedFd = sender
            .into_blocking_fd()
            .map_err(io("open the output pipe"))?;
        let for_stderr = for_stdout
            .try_clone()
            .map_err(io("share the output pipe"))?;
        let child = {
            // The command holds the pipe's write ends until it is dropped; dropping it at the end of this block is
            // what lets the reader see the end of the output.
            let mut command = Command::new(program);
            command
                .args(arguments)
                .current_dir(request.cwd.as_path())
                .env_clear()
                .envs(request.env.vars())
                .stdin(Stdio::null())
                .stdout(Stdio::from(for_stdout))
                .stderr(Stdio::from(for_stderr))
                .process_group(0)
                .kill_on_drop(true);
            command.spawn().map_err(|error| ExecError::Spawn {
                program: program.clone(),
                kind: error.kind(),
            })?
        };
        let pgid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .map(Pid::from_raw)
            .ok_or(ExecError::Io {
                op: "read the process id",
                kind: io::ErrorKind::InvalidData,
            })?;
        Ok(Box::new(Running {
            child,
            reader: Some(receiver),
            group: Group { pgid, armed: true },
            exit: None,
            grace: Duration::from_millis(grace.get()),
            delivered: false,
        }))
    }

    /// The process group of a command. Dropping an armed one kills it.
    struct Group {
        pgid: Pid,
        armed: bool,
    }

    impl Group {
        /// Sends `signal` to every process in the group; `false` when nobody was left to receive it. A group that is
        /// already gone is not an error.
        fn signal(&self, signal: Option<Signal>) -> Result<bool, ExecError> {
            match killpg(self.pgid, signal) {
                Ok(()) => Ok(true),
                // macOS answers EPERM, not ESRCH, when the only members left are zombies (their credentials are
                // gone). Every member is a child this executor started under the same user, so a real refusal cannot
                // be what EPERM means here.
                Err(Errno::ESRCH | Errno::EPERM) => Ok(false),
                Err(errno) => Err(ExecError::Io {
                    op: "signal the process group",
                    kind: io::Error::from(errno).kind(),
                }),
            }
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            if self.armed {
                // Nobody can handle a failure here and the group is the thing being removed: a failed kill means it
                // is already gone.
                killpg(self.pgid, Signal::SIGKILL).ok();
            }
        }
    }

    struct Running {
        child: Child,
        reader: Option<Receiver>,
        group: Group,
        exit: Option<ExitReport>,
        grace: Duration,
        delivered: bool,
    }

    fn report(status: ExitStatus) -> Result<ExitReport, ExecError> {
        match (status.code(), status.signal()) {
            (Some(code), _) => Ok(ExitReport::Code(code)),
            (None, Some(signal)) => Ok(ExitReport::Signal(signal)),
            (None, None) => Err(ExecError::Io {
                op: "read the exit status",
                kind: io::ErrorKind::InvalidData,
            }),
        }
    }

    impl Running {
        /// Records the main process's end and kills what it left in the group: a command that ends owns nothing that
        /// outlives it, and a grandchild holding the output pipe would otherwise hold the call until its timeout.
        fn exited(&mut self, status: io::Result<ExitStatus>) -> Result<(), ExecError> {
            let status = status.map_err(|error| ExecError::Io {
                op: "wait for the process",
                kind: error.kind(),
            })?;
            self.exit = Some(report(status)?);
            self.group.signal(Some(Signal::SIGKILL))?;
            self.group.armed = false;
            Ok(())
        }

        async fn next_event(&mut self) -> Result<Event, ExecError> {
            if self.delivered {
                return Err(ExecError::Finished);
            }
            let mut chunk = vec![0_u8; READ_CHUNK];
            loop {
                match (self.reader.as_mut(), self.exit) {
                    (Some(reader), None) => {
                        tokio::select! {
                            read = reader.read(&mut chunk) => match read {
                                Ok(0) => self.reader = None,
                                Ok(count) => return Ok(Event::Output(chunk.get(..count).unwrap_or(&[]).to_vec())),
                                Err(error) => return Err(ExecError::Io { op: "read the output", kind: error.kind() }),
                            },
                            status = self.child.wait() => self.exited(status)?,
                        }
                    }
                    (Some(reader), Some(_)) => match timeout(DRAIN_WAIT, reader.read(&mut chunk))
                        .await
                    {
                        Ok(Ok(count)) if count > 0 => {
                            return Ok(Event::Output(chunk.get(..count).unwrap_or(&[]).to_vec()));
                        }
                        Ok(Err(error)) => {
                            return Err(ExecError::Io {
                                op: "read the output",
                                kind: error.kind(),
                            });
                        }
                        // The end of the output, or a holder outside the group that will not let go.
                        Ok(Ok(_)) | Err(_) => self.reader = None,
                    },
                    (None, None) => {
                        let status = self.child.wait().await;
                        self.exited(status)?;
                    }
                    (None, Some(exit)) => {
                        self.delivered = true;
                        return Ok(Event::Exited(exit));
                    }
                }
            }
        }

        async fn end_group(&mut self) -> Result<(), ExecError> {
            if self.exit.is_some() {
                return Ok(());
            }
            self.group.signal(Some(Signal::SIGTERM))?;
            let deadline = Instant::now() + self.grace;
            let main = timeout(self.grace, self.child.wait()).await;
            if let Ok(status) = main {
                // The main process is gone; the rest of the group may still be winding down.
                self.exit = Some(report(status.map_err(|error| ExecError::Io {
                    op: "wait for the process",
                    kind: error.kind(),
                })?)?);
                while Instant::now() < deadline && self.group.signal(None)? {
                    sleep(POLL).await;
                }
            }
            self.group.signal(Some(Signal::SIGKILL))?;
            self.group.armed = false;
            if self.exit.is_none() {
                let status = self.child.wait().await;
                self.exit = Some(report(status.map_err(|error| ExecError::Io {
                    op: "wait for the process",
                    kind: error.kind(),
                })?)?);
            }
            Ok(())
        }
    }

    impl RunningCommand for Running {
        fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>> {
            Box::pin(self.next_event())
        }

        fn end(&mut self) -> BoxFuture<'_, Result<(), ExecError>> {
            Box::pin(self.end_group())
        }
    }
}
