//! `LocalExecutor`: a child of this process in its own process group (design §7.4).
//!
//! Output comes through one pipe that both stdout and stderr write to, so the bytes arrive in exactly the order the
//! command wrote them. The group, not just the child, is what ends: a guard kills it when the command is dropped, so a
//! grandchild cannot outlive a cancelled call. A command's whole life is one enum, `Phase`: the main process is alive
//! or reaped, the pipe open or closed, and the exit is handed over last. The group is held only while the process is
//! alive, and the exit is reported only after the group was killed. No `unsafe` is written here (R1): the pipe is
//! tokio's, the signal is `nix`'s.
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
    use std::mem;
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

    /// How long the pipe is waited for after the process group is gone: only a process that left the group (`setsid`)
    /// can still hold it open, and waiting longer for it would hang the call.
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
        Ok(Box::new(Running {
            phase: Phase::Alive(Alive {
                process: Process::of(child)?,
                pipe: Pipe::Open(receiver),
            }),
            grace: Duration::from_millis(grace.get()),
            drain: DRAIN_WAIT,
        }))
    }

    /// The process group of a command, named by its leader's id. Only a live group is ever held: dropping a `Group`
    /// kills it, and the one place a group is let go of is the moment its main process was reaped, which is the kill
    /// that command owes (a command that ends owns nothing that outlives it). So there is no group that "is not armed",
    /// and none is signalled once its command is over.
    struct Group {
        pgid: Pid,
    }

    impl Group {
        /// The group `child` leads: it was started with `process_group(0)`, so the group's id is its own.
        fn of(child: &Child) -> Result<Self, ExecError> {
            child
                .id()
                .and_then(group_id)
                .map(|pgid| Self { pgid })
                .ok_or(ExecError::Io {
                    op: "read the process id",
                    kind: io::ErrorKind::InvalidData,
                })
        }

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
            // Nobody can handle a failure here and the group is the thing being removed: a failed kill means it is
            // already gone.
            killpg(self.pgid, Signal::SIGKILL).ok();
        }
    }

    /// The group id of a leader with process id `pid`. `killpg` reads 0 as the caller's own group and every id it is
    /// given as a group of processes that were not started here, so only an id a started child can have names a group:
    /// 0 would reach this process and 1 the init group.
    fn group_id(pid: u32) -> Option<Pid> {
        i32::try_from(pid)
            .ok()
            .filter(|pid| *pid > 1)
            .map(Pid::from_raw)
    }

    /// The main process and its group, not yet waited for. Dropped, the process and every member of its group are
    /// killed (the child by `kill_on_drop`, the group by its own drop).
    struct Process {
        child: Child,
        group: Group,
    }

    impl Process {
        fn of(child: Child) -> Result<Self, ExecError> {
            let group = Group::of(&child)?;
            Ok(Self { child, group })
        }

        /// Ends the group as the executor promises: terminate, then kill after `grace`. Returns how the main process
        /// ended. Nothing here changes the command's phase, so a call dropped at any await leaves the process and its
        /// group exactly where they were (terminate may have been sent); the caller moves on when this has returned.
        async fn terminate(&mut self, grace: Duration) -> Result<ExitReport, ExecError> {
            self.group.signal(Some(Signal::SIGTERM))?;
            let deadline = Instant::now() + grace;
            if let Ok(status) = timeout(grace, self.child.wait()).await {
                let exit = exit_of(status)?;
                // The main process is gone; the rest of the group may still be winding down.
                while Instant::now() < deadline && self.group.signal(None)? {
                    sleep(POLL).await;
                }
                Ok(exit)
            } else {
                // The grace is over and the main process still runs: kill the group, then collect the process.
                self.group.signal(Some(Signal::SIGKILL))?;
                exit_of(self.child.wait().await)
            }
        }
    }

    /// How the main process ended, as the report a caller reads.
    fn exit_of(status: io::Result<ExitStatus>) -> Result<ExitReport, ExecError> {
        let status = status.map_err(|error| ExecError::Io {
            op: "wait for the process",
            kind: error.kind(),
        })?;
        match (status.code(), status.signal()) {
            (Some(code), _) => Ok(ExitReport::Code(code)),
            (None, Some(signal)) => Ok(ExitReport::Signal(signal)),
            (None, None) => Err(ExecError::Io {
                op: "read the exit status",
                kind: io::ErrorKind::InvalidData,
            }),
        }
    }

    /// The read end of the output pipe, while it still delivers.
    enum Pipe {
        /// Bytes may still come.
        Open(Receiver),
        /// The writers are gone, or what is left is not waited for.
        Closed,
    }

    impl Pipe {
        /// Open to closed: the read end is dropped, and whoever still writes to it gets the broken pipe.
        fn close(&mut self) {
            *self = Self::Closed;
        }

        /// Hands the pipe over to the next phase and leaves a closed one behind, in a phase that is dropped at once.
        fn hand_over(&mut self) -> Self {
            mem::replace(self, Self::Closed)
        }
    }

    /// Where a command is. Two things end on their own, the main process and its output, and the exit is handed over
    /// last; each variant owns exactly what exists in its place:
    ///
    /// - streaming: `Alive` with an open pipe. The process, its group and the read end.
    /// - waiting: `Alive` with a closed pipe (the output ended and the process goes on). The process and its group.
    /// - draining: `Reaped` with an open pipe (the process is gone, its group killed, what it wrote is read out). The
    ///   exit and the read end.
    /// - exited: `Reaped` with a closed pipe. The exit.
    /// - `Delivered`: nothing.
    ///
    /// The pipe is the one nested part, so the transitions that move a phase on never move the child: the pipe is
    /// handed over and the old phase, process and group with it, is dropped by the assignment of the new one. The phase
    /// is not taken out of `Running` while a call awaits, which is what keeps `next` and `end` cancel safe.
    ///
    /// The exit and the end of the output can come in either order, and each has its path: the exit first reaps the
    /// process and reads the pipe out (draining), the end of the output first closes the pipe and goes on waiting
    /// (waiting). Both ready at one poll, the exit wins (`Alive::watch` is `biased`). `end` and the process's own exit
    /// are the same pair: whichever the process met first is the exit reported. Every order gives the same events: the
    /// bytes, then the exit, once.
    enum Phase {
        Alive(Alive),
        Reaped(Reaped),
        Delivered,
    }

    /// The main process has not been reaped. Its group is live.
    struct Alive {
        process: Process,
        pipe: Pipe,
    }

    /// The main process was reaped as `exit` and what it left in its group was killed.
    struct Reaped {
        exit: ExitReport,
        pipe: Pipe,
    }

    /// What one read of the pipe returned.
    enum Read {
        Bytes(usize),
        /// The end of the output, or a holder that did not let go in time.
        Closed,
        Failed(io::ErrorKind),
    }

    impl From<io::Result<usize>> for Read {
        fn from(read: io::Result<usize>) -> Self {
            match read {
                Ok(0) => Self::Closed,
                Ok(count) => Self::Bytes(count),
                Err(error) => Self::Failed(error.kind()),
            }
        }
    }

    /// What an `Alive` command showed first.
    enum Seen {
        Read(Read),
        /// The main process ended (or waiting for it failed).
        Reaped(io::Result<ExitStatus>),
    }

    impl Alive {
        /// Waits for the next thing that happens. Cancel safe: a read and a wait for the child both are, and nothing
        /// is changed before one of them resolves.
        ///
        /// The exit and a read can be ready at the same poll, and the winner is the exit, by the `biased` order and not
        /// by scheduling: the main process ending is what ends the command, so it is looked at first, and what is
        /// already in the pipe is read after it, in the `Reaped` phase. The event stream is the same bytes and then the
        /// exit whichever came first; the order only decides when the group is killed (at once, not after a flood of
        /// output has been read out).
        async fn watch(&mut self, chunk: &mut [u8]) -> Seen {
            match &mut self.pipe {
                Pipe::Open(reader) => tokio::select! {
                    biased;
                    status = self.process.child.wait() => Seen::Reaped(status),
                    read = reader.read(chunk) => Seen::Read(Read::from(read)),
                },
                Pipe::Closed => Seen::Reaped(self.process.child.wait().await),
            }
        }

        /// The transition out of `Alive`: the main process ended as `exit`. Returns the phase that takes its place;
        /// replacing the phase with it drops this one, and the drop kills what the process left in its group. Call it
        /// only to replace the phase.
        fn reaped(&mut self, exit: ExitReport) -> Phase {
            Phase::Reaped(Reaped {
                exit,
                pipe: self.pipe.hand_over(),
            })
        }
    }

    /// One read of a pipe after the process is gone, bounded by `window`. A read that is ready wins over the window
    /// (`timeout` looks at the read first), so bytes already in the pipe are never given up for the clock.
    async fn drain(reader: &mut Receiver, chunk: &mut [u8], window: Duration) -> Read {
        match timeout(window, reader.read(chunk)).await {
            Ok(read) => Read::from(read),
            // A holder outside the group that will not let go.
            Err(_) => Read::Closed,
        }
    }

    /// A command that was started.
    struct Running {
        phase: Phase,
        /// How long `end` waits for the process after terminate, before the kill.
        grace: Duration,
        /// How long a pipe is waited for once its process is gone ([`DRAIN_WAIT`] as started; a test passes its own, so none waits out the real window).
        drain: Duration,
    }

    /// The error for a read that failed.
    fn unreadable(kind: io::ErrorKind) -> ExecError {
        ExecError::Io {
            op: "read the output",
            kind,
        }
    }

    /// The bytes a read of `count` put at the start of `chunk`, as an event.
    fn output(chunk: &[u8], count: usize) -> Result<Event, ExecError> {
        chunk
            .get(..count)
            .map(|bytes| Event::Output(bytes.to_vec()))
            .ok_or_else(|| unreadable(io::ErrorKind::InvalidData))
    }

    impl Running {
        async fn next_event(&mut self) -> Result<Event, ExecError> {
            let mut chunk = vec![0_u8; READ_CHUNK];
            loop {
                match &mut self.phase {
                    Phase::Alive(alive) => match alive.watch(&mut chunk).await {
                        Seen::Read(Read::Bytes(count)) => return output(&chunk, count),
                        Seen::Read(Read::Failed(kind)) => return Err(unreadable(kind)),
                        Seen::Read(Read::Closed) => alive.pipe.close(),
                        Seen::Reaped(status) => self.phase = alive.reaped(exit_of(status)?),
                    },
                    Phase::Reaped(reaped) => match &mut reaped.pipe {
                        Pipe::Open(reader) => match drain(reader, &mut chunk, self.drain).await {
                            Read::Bytes(count) => return output(&chunk, count),
                            Read::Failed(kind) => return Err(unreadable(kind)),
                            Read::Closed => reaped.pipe.close(),
                        },
                        Pipe::Closed => {
                            let exit = reaped.exit;
                            self.phase = Phase::Delivered;
                            return Ok(Event::Exited(exit));
                        }
                    },
                    Phase::Delivered => return Err(ExecError::Finished),
                }
            }
        }

        async fn end_group(&mut self) -> Result<(), ExecError> {
            match &mut self.phase {
                Phase::Alive(alive) => {
                    let exit = alive.process.terminate(self.grace).await?;
                    self.phase = alive.reaped(exit);
                    Ok(())
                }
                // The process is already gone and its group with it.
                Phase::Reaped(_) | Phase::Delivered => Ok(()),
            }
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

    // The live phases are driven here by a real `sh` that only exits when the test lets it (`Held`), so every order of
    // its exit and its output is made by the test and no test waits for a length of time. What needs a group of
    // processes (the grandchildren) is in `tests/tools_suite/shell.rs`.
    #[cfg(test)]
    mod tests {
        use std::future::ready;

        use tokio::io::AsyncWriteExt;
        use tokio::net::unix::pipe::Sender;
        use tokio::process::ChildStdin;

        use super::*;

        /// The next event, failing the test instead of hanging it when a phase never moves on. The bound is a guard
        /// against a hang; no test relies on how long it takes.
        async fn next(command: &mut Running) -> Result<Event, ExecError> {
            tokio::time::timeout(Duration::from_secs(30), command.next_event())
                .await
                .expect("the next event came within 30 s")
        }

        /// A command whose exit and output the test decides: `sh` waits on its input until the test drops it, with a
        /// sleeper in its group (started when `new` returns), and the output pipe has no other writer than the test's.
        struct Held {
            command: Running,
            writer: Option<Sender>,
            input: Option<ChildStdin>,
        }

        impl Held {
            /// A live command; `drain` is how long its pipe is waited for after the reap.
            async fn new(drain: Duration) -> Self {
                let (writer, reader) = pipe().expect("a pipe");
                // The shell says on its standard error, which only this test reads, that its sleeper is started.
                let (started, mut said) = pipe().expect("a pipe for the shell to say it started");
                let mut process = Command::new("/bin/sh");
                process
                    .args(["-c", "sleep 300 & echo up >&2; read line"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(
                        started.into_blocking_fd().expect("the write end"),
                    ))
                    .process_group(0)
                    .kill_on_drop(true);
                let mut child = process.spawn().expect("sh starts");
                drop(process);
                let input = child.stdin.take();
                said.read_exact(&mut [0_u8; 3])
                    .await
                    .expect("the shell says it started");
                Self {
                    command: Running {
                        phase: Phase::Alive(Alive {
                            process: Process::of(child).expect("a started child leads a group"),
                            pipe: Pipe::Open(reader),
                        }),
                        grace: Duration::from_secs(30),
                        drain,
                    },
                    writer: Some(writer),
                    input,
                }
            }

            fn alive(&mut self) -> &mut Alive {
                match &mut self.command.phase {
                    Phase::Alive(alive) => alive,
                    Phase::Reaped(_) | Phase::Delivered => panic!("the command is no longer alive"),
                }
            }

            /// Bytes the process "wrote", in the pipe at once.
            async fn write(&mut self, bytes: &[u8]) {
                let writer = self.writer.as_mut().expect("the output is still open");
                writer
                    .write_all(bytes)
                    .await
                    .expect("the pipe takes the bytes");
            }

            /// The last writer of the output goes away: the reader will see the end.
            fn close_output(&mut self) {
                drop(self.writer.take());
            }

            /// The process's input ends, so it exits, with code 1 (`read` met the end).
            fn let_it_exit(&mut self) {
                drop(self.input.take());
            }

            /// Waits until the process has exited (its status is kept by the child), so that the exit is ready, not
            /// only coming.
            async fn exited(&mut self) {
                self.let_it_exit();
                self.alive()
                    .process
                    .child
                    .wait()
                    .await
                    .expect("sh was waited for");
            }

            /// What `watch` shows now.
            async fn watch(&mut self) -> Seen {
                let mut chunk = vec![0_u8; READ_CHUNK];
                tokio::time::timeout(Duration::from_secs(30), self.alive().watch(&mut chunk))
                    .await
                    .expect("the command showed something within 30 s")
            }

            /// Whether `watch` has nothing to show at this poll: it is polled once and dropped.
            async fn shows_nothing_yet(&mut self) -> bool {
                let mut chunk = vec![0_u8; READ_CHUNK];
                let alive = self.alive();
                tokio::select! {
                    biased;
                    _ = alive.watch(&mut chunk) => false,
                    () = ready(()) => true,
                }
            }

            /// The transition out of `Alive` that `next_event` makes on a reap, made here from a `Seen` the test saw.
            fn reap(&mut self, status: io::Result<ExitStatus>) {
                let exit = exit_of(status).expect("a status that is a code or a signal");
                let alive = self.alive();
                self.command.phase = alive.reaped(exit);
            }
        }

        fn reaped(exit: ExitReport, pipe: Pipe) -> Running {
            Running {
                phase: Phase::Reaped(Reaped { exit, pipe }),
                grace: Duration::ZERO,
                drain: Duration::ZERO,
            }
        }

        #[test]
        fn a_process_id_that_would_signal_more_than_the_command_is_not_a_group_id() {
            assert_eq!(group_id(0), None, "0 is the caller's own group");
            assert_eq!(group_id(1), None, "1 is the init group");
            assert_eq!(
                group_id(2),
                Some(Pid::from_raw(2)),
                "the smallest id a started child can have"
            );
            assert_eq!(group_id(u32::MAX), None, "it does not fit a pid_t");
        }

        #[test]
        fn a_status_is_a_code_a_signal_or_a_named_error() {
            assert_eq!(
                exit_of(Ok(ExitStatus::from_raw(0))),
                Ok(ExitReport::Code(0)),
                "a clean exit"
            );
            assert_eq!(
                exit_of(Ok(ExitStatus::from_raw(3 << 8))),
                Ok(ExitReport::Code(3)),
                "the exit code is the one the process chose"
            );
            assert_eq!(
                exit_of(Ok(ExitStatus::from_raw(9))),
                Ok(ExitReport::Signal(9)),
                "a process a signal ended has no code"
            );
            assert_eq!(
                exit_of(Ok(ExitStatus::from_raw(0x137f))),
                Err(ExecError::Io {
                    op: "read the exit status",
                    kind: io::ErrorKind::InvalidData
                }),
                "a stopped process has neither: a named error, not an invented exit"
            );
        }

        #[test]
        fn a_read_is_bytes_the_end_or_a_failure() {
            assert!(
                matches!(Read::from(Ok(0)), Read::Closed),
                "a read of nothing is the end of the output"
            );
            assert!(
                matches!(Read::from(Ok(5)), Read::Bytes(5)),
                "a read of 5 is 5 bytes"
            );
            assert!(
                matches!(
                    Read::from(Err(io::ErrorKind::BrokenPipe.into())),
                    Read::Failed(io::ErrorKind::BrokenPipe)
                ),
                "a failed read keeps its kind"
            );
        }

        #[test]
        fn more_bytes_than_the_buffer_holds_is_a_named_error_and_not_an_empty_chunk() {
            assert_eq!(
                output(b"ab", 2),
                Ok(Event::Output(b"ab".to_vec())),
                "the bytes the read put at the start"
            );
            assert_eq!(
                output(b"ab", 3),
                Err(ExecError::Io {
                    op: "read the output",
                    kind: io::ErrorKind::InvalidData
                }),
                "a count past the buffer cannot come from a read"
            );
        }

        #[tokio::test]
        async fn a_reaped_command_reads_what_is_left_then_reports_its_exit_once() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"left\n").await.expect("the write");
            drop(sender);
            let mut command = reaped(ExitReport::Code(7), Pipe::Open(receiver));
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(b"left\n".to_vec())),
                "what the process wrote comes before its exit"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(7))),
                "the end of the output is the exit"
            );
            assert_eq!(
                next(&mut command).await,
                Err(ExecError::Finished),
                "nothing follows the exit"
            );
        }

        #[tokio::test]
        async fn a_writer_outside_the_group_is_given_up_when_the_drain_window_is_over() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"late").await.expect("the write");
            let mut command = reaped(ExitReport::Code(0), Pipe::Open(receiver));
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(b"late".to_vec())),
                "the bytes already in the pipe are read, whatever the window"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(0))),
                "the writer holds the pipe open and has nothing more, so the window is over and the exit comes"
            );
            assert!(
                matches!(command.phase, Phase::Delivered),
                "the read end was given up with the pipe, and the command is over"
            );
            drop(sender);
        }

        // The inputs of a live command are the main process's exit and the pipe: bytes, or the end of the output. The
        // exit is ready with bytes, with the end of the output, or alone; the tests below are each order of them.

        #[tokio::test]
        async fn bytes_alone_are_read_and_the_command_stays_alive() {
            let mut held = Held::new(Duration::ZERO).await;
            held.write(b"hi").await;
            assert!(
                matches!(held.watch().await, Seen::Read(Read::Bytes(2))),
                "two bytes were written and the process has not exited"
            );
            assert!(
                matches!(held.command.phase, Phase::Alive(_)),
                "reading changes no phase"
            );
        }

        #[tokio::test]
        async fn the_end_of_the_output_alone_leaves_the_process_to_be_waited_for() {
            let mut held = Held::new(Duration::ZERO).await;
            held.close_output();
            assert!(
                matches!(held.watch().await, Seen::Read(Read::Closed)),
                "the only writer left, so the output ended"
            );
            held.alive().pipe.close();
            assert!(
                held.shows_nothing_yet().await,
                "the process still runs, so nothing is reported at the end of the output"
            );
            held.let_it_exit();
            let Seen::Reaped(status) = held.watch().await else {
                panic!("the process exited and nothing else is left to show");
            };
            held.reap(status);
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "the exit is the report, and no output is waited for"
            );
            assert_eq!(
                next(&mut held.command).await,
                Err(ExecError::Finished),
                "once"
            );
        }

        #[tokio::test]
        async fn the_exit_alone_is_reaped_and_the_output_is_read_out_after_it() {
            let mut held = Held::new(Duration::ZERO).await;
            held.let_it_exit();
            let Seen::Reaped(status) = held.watch().await else {
                panic!("the process exited and nothing else is ready");
            };
            held.reap(status);
            assert!(
                matches!(
                    &held.command.phase,
                    Phase::Reaped(Reaped {
                        pipe: Pipe::Open(_),
                        ..
                    })
                ),
                "the pipe is carried over open, to be read out"
            );
            held.write(b"after\n").await;
            held.close_output();
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Output(b"after\n".to_vec())),
                "what was written after the exit was seen is still read"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "then the exit"
            );
        }

        #[tokio::test]
        async fn an_exit_ready_with_bytes_wins_and_the_bytes_are_read_after_it() {
            let mut held = Held::new(Duration::ZERO).await;
            held.write(b"late\n").await;
            held.exited().await;
            let Seen::Reaped(status) = held.watch().await else {
                panic!("the exit is first in the order, bytes or not");
            };
            held.reap(status);
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Output(b"late\n".to_vec())),
                "the bytes that were ready are read out of the pipe after the reap"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "and then the exit"
            );
        }

        #[tokio::test]
        async fn an_exit_ready_with_the_end_of_the_output_wins_and_reports_once() {
            let mut held = Held::new(Duration::ZERO).await;
            held.close_output();
            held.exited().await;
            let Seen::Reaped(status) = held.watch().await else {
                panic!("the exit is first in the order, the end of the output or not");
            };
            held.reap(status);
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "the exit"
            );
            assert_eq!(
                next(&mut held.command).await,
                Err(ExecError::Finished),
                "and nothing after it"
            );
        }

        #[tokio::test]
        async fn ending_a_command_whose_process_has_not_exited_reports_the_terminate() {
            let mut held = Held::new(Duration::ZERO).await;
            held.command.end_group().await.expect("the group ends");
            assert!(
                matches!(held.command.phase, Phase::Reaped(_)),
                "ending reaped the process, so the group is gone"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Signal(15))),
                "the process died of the terminate the end sent"
            );
        }

        #[tokio::test]
        async fn ending_a_command_whose_process_has_already_exited_keeps_its_own_exit() {
            let mut held = Held::new(Duration::ZERO).await;
            held.exited().await;
            held.command.end_group().await.expect("the group ends");
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "the exit the process chose, not the terminate that came after it"
            );
        }

        #[tokio::test]
        async fn dropping_a_command_that_waits_for_its_process_kills_the_group() {
            let mut held = Held::new(Duration::ZERO).await;
            held.close_output();
            assert!(
                matches!(held.watch().await, Seen::Read(Read::Closed)),
                "the output ended"
            );
            held.alive().pipe.close();
            let pgid = held.alive().process.group.pgid;
            let Held { command, input, .. } = held;
            // The leader dies of its own drop; the sleeper in its group is what only the group's drop ends.
            drop(command);
            let gone = async {
                // The kernel ends the group at the kill and the child is collected a moment later: poll for it.
                while killpg(pgid, None).is_ok() {
                    sleep(POLL).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(30), gone)
                .await
                .expect("the group was gone within 30 s of the drop");
            drop(input);
        }

        #[tokio::test]
        async fn ending_a_command_that_is_reaped_or_delivered_signals_nothing_and_succeeds() {
            let mut gone = reaped(ExitReport::Signal(15), Pipe::Closed);
            assert_eq!(
                gone.end_group().await,
                Ok(()),
                "the process is gone and its group with it"
            );
            assert_eq!(
                next(&mut gone).await,
                Ok(Event::Exited(ExitReport::Signal(15))),
                "ending it did not take its exit away"
            );
            assert_eq!(
                gone.end_group().await,
                Ok(()),
                "and ending a command whose exit was delivered is as little an error"
            );
            assert_eq!(
                next(&mut gone).await,
                Err(ExecError::Finished),
                "the exit stays delivered"
            );
        }
    }
}
