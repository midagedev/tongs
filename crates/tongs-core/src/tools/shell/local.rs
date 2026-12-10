//! `LocalExecutor`: a child of this process in its own process group (design §7.4).
//!
//! Output comes through one pipe that both stdout and stderr write to, so the bytes arrive in exactly the order the
//! command wrote them. The group, not just the child, is what ends: a guard kills it when the command is dropped, so a
//! grandchild cannot outlive a cancelled call. A command's whole life is one enum, `Phase`: the main process is alive
//! or reaped, the pipe open or closed, and the exit is handed over last. The group is held only while the process is
//! alive, the exit is reported only after the group was killed, and what is read after the process is gone is read
//! until a deadline fixed at the reap, so a writer that left the group cannot hold a command open. No `unsafe` is
//! written here (R1): the pipe is tokio's, the signal is `nix`'s.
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
    use std::future::{Future, poll_fn};
    use std::io;
    use std::mem;
    use std::os::fd::OwnedFd;
    use std::os::unix::process::ExitStatusExt;
    use std::pin::pin;
    use std::process::{ExitStatus, Stdio};
    use std::task::Poll;
    use std::time::Duration;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use tokio::io::AsyncReadExt;
    use tokio::net::unix::pipe::{Receiver, pipe};
    use tokio::process::{Child, Command};
    use tokio::time::{Instant, sleep, timeout, timeout_at};

    use super::{BoxFuture, Millis};
    use crate::tools::shell::executor::{
        EndOutcome, Event, ExecError, ExecRequest, ExitReport, RunningCommand,
    };

    /// One read from the pipe.
    const READ_CHUNK: usize = 8 * 1024;

    /// How long after the main process was reaped its output is still read, in total: the deadline is fixed at the reap
    /// and a read never renews it. Only a process that left the group (`setsid`) can still hold the pipe open then, and
    /// one that keeps writing would hold the call for ever if every read began a window of its own.
    // PIN(2026-12-10): design value, kept from the per-read window it replaces (PIN 2026-12-09). The group is killed at
    // the reap and the kernel closes every descriptor of a killed group within milliseconds, so what the group wrote is
    // in the pipe long before 300 ms have passed; what a writer outside the group adds after that is not the command's.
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
    ///
    /// # A group id that names another group
    ///
    /// `killpg` names a group by number, and once a group is gone its number can name another. POSIX forbids giving a
    /// new process an id that is still a live group's, and Linux and macOS keep to it, so the number is safe for as
    /// long as one member of the group lives, its leader reaped or not. It stops being safe when the last member is
    /// gone. A signal then reaches a stranger only if the number was handed out again, the stranger leads a group of its
    /// own, and the signal is sent after that: a wrap of the whole id space (32 768 ids by default on Linux, more where
    /// the system raises it) between the last member's end and the signal.
    ///
    /// The only signal that can be late is the SIGKILL of this guard's drop, and only when the drop finds the phase
    /// still `Alive` with the leader already reaped, which `Process::terminate` does while the rest of the group winds
    /// down:
    ///
    /// - `terminate` returns: its last look at the group (signal 0, every `POLL`) found it empty, or the grace ran out
    ///   with members alive, which hold the id. The kill follows within microseconds, so a stranger needs a wrap inside
    ///   that.
    /// - The `end` future is dropped inside the wind-down, or a status could not be read: the phase stays `Alive` and
    ///   the kill comes when the command is dropped. The tool drops the command with its call, at once. A host that
    ///   cuts `end` off and keeps the command drops it whenever it likes, and that is the one window that is not short.
    ///
    /// The harm of a hit is one SIGKILL to a process group of the same user, and it needs the wrap. That is accepted:
    /// closing it means keeping the leader unreaped until the group is empty (`waitid` with `WNOWAIT`) or holding a
    /// pidfd, and std and tokio offer neither without `unsafe`. A reap through `Running::next` has no await between
    /// the wait returning and the group's drop, so the window is not open there at all.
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
        ///
        /// EPERM is read as "no group", which is true when every member is a process this executor started as this
        /// user: such a process can always be signalled, so what remains is macOS's answer for a group of zombies (their
        /// credentials are gone, and Linux answers success). It is not true for a member that changed its real user id (a
        /// program run through `sudo`): nobody but root can signal that, and when it is the only member left the group is
        /// reported gone while it runs. Nothing this executor can send ends it, and reporting the group gone is what lets
        /// the call end.
        fn signal(&self, signal: Option<Signal>) -> Result<bool, ExecError> {
            match killpg(self.pgid, signal) {
                Ok(()) => Ok(true),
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

        /// How the main process ended, if it already has, without waiting for it: the exit of a process that ended
        /// before this was asked, and had not been collected yet.
        fn exit_so_far(&mut self) -> Result<Option<ExitReport>, ExecError> {
            self.child.try_wait().transpose().map(exit_of).transpose()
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

    /// The read end of the output pipe of a command whose process is alive.
    ///
    /// Closing it is what ends the output for the writers: whoever still writes to a pipe nobody reads gets the broken
    /// pipe, and a shell loop that writes dies of it. The write fails once no process holds a read end. A child that
    /// another thread of the host is starting holds a copy of every descriptor of the host from its fork to its exec,
    /// which closes the close-on-exec ones, so the writer is told at that exec at the latest. On Linux that is all:
    /// `pipe2` makes both ends close-on-exec in the call that creates them. macOS makes the pipe and then sets the flag
    /// in further calls, so a child forked in between can keep the read end for as long as it lives, and the writer is
    /// then not told. Nothing here can close that window, and the end of a command does not wait for such a writer
    /// (see `Draining`).
    enum Pipe {
        /// Bytes may still come.
        Open(Receiver),
        /// The writers are gone: the output ended, and the process goes on.
        Closed,
    }

    impl Pipe {
        /// Open to closed: the read end is dropped.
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
    /// - `Draining`: the process is gone and its group killed, and what it wrote is read out. The exit, the read end
    ///   and the deadline of that reading.
    /// - `Exited`: the exit, to be handed over.
    /// - `Delivered`: nothing.
    ///
    /// The pipe is the one nested part, so the transitions that move a phase on never move the child: the pipe is
    /// handed over and the old phase, process and group with it, is dropped by the assignment of the new one. The phase
    /// is not taken out of `Running` while a call awaits, which is what keeps `next` and `end` cancel safe.
    ///
    /// The exit and the end of the output can come in either order, and each has its path: the exit first reaps the
    /// process and reads the pipe out (`Draining`), the end of the output first closes the pipe and goes on waiting.
    /// Both ready at one poll, the exit wins (`Alive::watch` looks at it first). `end` and the process's own exit are
    /// the same pair: whichever the process met first is the exit reported, and `end` says which it was
    /// ([`EndOutcome`]). Every order gives the same events: the bytes, then the exit, once.
    ///
    /// In `Draining` the end of the output and the deadline are the two ways out, and a deadline that has passed wins
    /// over a read that is ready: bytes that a writer outside the group still produces are not waited for, and the
    /// read end is dropped with the phase.
    enum Phase {
        Alive(Alive),
        Draining(Draining),
        Exited(ExitReport),
        Delivered,
    }

    /// The main process has not been reaped. Its group is live.
    struct Alive {
        process: Process,
        pipe: Pipe,
    }

    /// The main process was reaped as `exit` and what it left in its group was killed. What it wrote is read until the
    /// end of the output or `until`, whichever comes first.
    struct Draining {
        exit: ExitReport,
        reader: Receiver,
        until: Instant,
    }

    /// What one read of the pipe returned.
    enum Read {
        Bytes(usize),
        /// The end of the output.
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

    /// What one step of draining showed.
    enum Drained {
        Read(Read),
        /// The deadline passed before the output ended.
        Expired,
    }

    impl Alive {
        /// Waits for the next thing that happens. Cancel safe: a read and a wait for the child both are, and nothing
        /// is changed before one of them resolves.
        ///
        /// The exit and a read can be ready at the same poll, and the winner is the exit, by the order of the two polls
        /// below at every poll and not by scheduling: the main process ending is what ends the command, so it is looked
        /// at first, and what is already in the pipe is read after it, in the `Draining` phase. The event stream is the
        /// same bytes and then the exit whichever came first; the order only decides when the group is killed (at once,
        /// not after a flood of output has been read out).
        async fn watch(&mut self, chunk: &mut [u8]) -> Seen {
            let mut wait = pin!(self.process.child.wait());
            match &mut self.pipe {
                Pipe::Open(reader) => {
                    let mut read = pin!(reader.read(chunk));
                    poll_fn(|cx| {
                        if let Poll::Ready(status) = wait.as_mut().poll(cx) {
                            return Poll::Ready(Seen::Reaped(status));
                        }
                        read.as_mut()
                            .poll(cx)
                            .map(|read| Seen::Read(Read::from(read)))
                    })
                    .await
                }
                Pipe::Closed => Seen::Reaped(wait.await),
            }
        }

        /// The transition out of `Alive`: the main process ended as `exit`, and what it left is read until `until`.
        /// Returns the phase that takes its place; replacing the phase with it drops this one, and the drop kills what
        /// the process left in its group. Call it only to replace the phase.
        fn reaped(&mut self, exit: ExitReport, until: Instant) -> Phase {
            match self.pipe.hand_over() {
                Pipe::Open(reader) => Phase::Draining(Draining {
                    exit,
                    reader,
                    until,
                }),
                Pipe::Closed => Phase::Exited(exit),
            }
        }
    }

    impl Draining {
        /// One read of the pipe, bounded by the deadline. The deadline is looked at before the read, so a writer that
        /// keeps the pipe full cannot keep it open: the winner of a passed deadline and a ready read is the deadline,
        /// by this order. The clock is read here, in the step that waits, and never in a transition.
        ///
        /// The price of that order is that bytes already in the pipe are given up too when the deadline passes before
        /// they are read, which happens only to a caller that does not ask for the next event for the whole window
        /// after the reap. `drive` asks at once.
        async fn read(&mut self, chunk: &mut [u8]) -> Drained {
            if Instant::now() >= self.until {
                return Drained::Expired;
            }
            match timeout_at(self.until, self.reader.read(chunk)).await {
                Ok(read) => Drained::Read(Read::from(read)),
                Err(_) => Drained::Expired,
            }
        }

        /// The transition out of `Draining`: the output ended or the deadline passed, and the exit is next. Replacing
        /// the phase with the result drops this one and the read end with it, so whoever still writes gets the broken
        /// pipe.
        fn finished(&mut self) -> Phase {
            Phase::Exited(self.exit)
        }
    }

    /// A command that was started.
    struct Running {
        phase: Phase,
        /// How long `end` waits for the process after terminate, before the kill.
        grace: Duration,
        /// How long the output is read once its process is gone ([`DRAIN_WAIT`] as started; a test passes its own, so
        /// none waits out the real window).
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

    /// The deadline of a reading that starts now. The clock is read here, where a reap is seen, and handed to the
    /// transition (`Alive::reaped`), which reads no clock.
    fn until(window: Duration) -> Instant {
        Instant::now() + window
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
                        Seen::Reaped(status) => {
                            self.phase = alive.reaped(exit_of(status)?, until(self.drain));
                        }
                    },
                    Phase::Draining(draining) => match draining.read(&mut chunk).await {
                        Drained::Read(Read::Bytes(count)) => return output(&chunk, count),
                        Drained::Read(Read::Failed(kind)) => return Err(unreadable(kind)),
                        Drained::Read(Read::Closed) | Drained::Expired => {
                            self.phase = draining.finished();
                        }
                    },
                    Phase::Exited(exit) => {
                        let exit = *exit;
                        self.phase = Phase::Delivered;
                        return Ok(Event::Exited(exit));
                    }
                    Phase::Delivered => return Err(ExecError::Finished),
                }
            }
        }

        async fn end_group(&mut self) -> Result<EndOutcome, ExecError> {
            match &mut self.phase {
                Phase::Alive(alive) => {
                    // The exit is looked at once before anything is signalled: a process that ended before this call,
                    // and was not collected yet, keeps its own exit.
                    if let Some(exit) = alive.process.exit_so_far()? {
                        self.phase = alive.reaped(exit, until(self.drain));
                        return Ok(EndOutcome::AlreadyExited);
                    }
                    let exit = alive.process.terminate(self.grace).await?;
                    self.phase = alive.reaped(exit, until(self.drain));
                    Ok(EndOutcome::Signalled)
                }
                // The process is gone and its group with it.
                Phase::Draining(_) | Phase::Exited(_) | Phase::Delivered => {
                    Ok(EndOutcome::AlreadyExited)
                }
            }
        }
    }

    impl RunningCommand for Running {
        fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>> {
            Box::pin(self.next_event())
        }

        fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>> {
            Box::pin(self.end_group())
        }
    }

    // The live phases are driven here by a real `sh` that only exits when the test lets it (`Held`), so every order of
    // its exit and its output is made by the test and no test waits for a length of time. What needs a group of
    // processes (the grandchildren) is in `tests/tools_suite/shell.rs`.
    //
    // A deadline is a value the test makes: `far()` is one nobody waits for, `passed()` one that is over when it is
    // made, so what the deadline decides is decided by the test and not by a clock.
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

        /// A deadline no test waits for.
        fn far() -> Instant {
            Instant::now() + Duration::from_secs(3600)
        }

        /// A deadline that is over when it is made.
        fn passed() -> Instant {
            Instant::now()
        }

        /// A command whose exit and output the test decides: `sh` waits on its input until the test drops it, with a
        /// sleeper in its group (started when `new` returns), and the output pipe has no other writer than the test's.
        struct Held {
            command: Running,
            writer: Option<Sender>,
            input: Option<ChildStdin>,
        }

        impl Held {
            /// A live command. Its output is read for as long as the test keeps the writer open (`far`), so a test that
            /// reads the output out closes the writer first.
            async fn new() -> Self {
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
                        drain: Duration::from_secs(3600),
                    },
                    writer: Some(writer),
                    input,
                }
            }

            fn alive(&mut self) -> &mut Alive {
                match &mut self.command.phase {
                    Phase::Alive(alive) => alive,
                    Phase::Draining(_) | Phase::Exited(_) | Phase::Delivered => {
                        panic!("the command is no longer alive")
                    }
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
                let until = until(self.command.drain);
                let alive = self.alive();
                self.command.phase = alive.reaped(exit, until);
            }
        }

        /// A command whose process is gone and whose output is read until `until`.
        fn draining(exit: ExitReport, reader: Receiver, until: Instant) -> Running {
            Running {
                phase: Phase::Draining(Draining {
                    exit,
                    reader,
                    until,
                }),
                grace: Duration::ZERO,
                drain: Duration::ZERO,
            }
        }

        /// A command whose process is gone and whose output is over: only its exit is left.
        fn exited(exit: ExitReport) -> Running {
            Running {
                phase: Phase::Exited(exit),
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

        // The inputs of a draining command are the bytes, the end of the output and the deadline. The deadline is
        // either over or not when the step starts, and the winner is named: a deadline that is over wins.

        #[tokio::test]
        async fn a_draining_command_reads_what_is_left_then_reports_its_exit_once() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"left\n").await.expect("the write");
            drop(sender);
            let mut command = draining(ExitReport::Code(7), receiver, far());
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(b"left\n".to_vec())),
                "a deadline that has not passed lets the bytes through, and they come before the exit"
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
        async fn a_deadline_that_has_passed_wins_over_a_read_that_is_ready() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"late").await.expect("the write");
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(0))),
                "the writer holds the pipe and keeps it full, so only the deadline ends the reading, and it comes first"
            );
            assert!(
                matches!(command.phase, Phase::Delivered),
                "the read end was given up with the pipe, and the command is over"
            );
            drop(sender);
        }

        #[tokio::test]
        async fn a_writer_that_never_stops_cannot_hold_a_draining_command_after_its_deadline() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            let mut command = draining(ExitReport::Code(0), receiver, far());
            // Every read finds bytes ready, as it would from a writer that never stops: the deadline is what ends it.
            for round in 0..64 {
                sender.write_all(b"x").await.expect("the write");
                assert_eq!(
                    next(&mut command).await,
                    Ok(Event::Output(b"x".to_vec())),
                    "round {round}: before the deadline every read is served"
                );
            }
            sender.write_all(b"x").await.expect("the write");
            let Phase::Draining(reading) = &mut command.phase else {
                panic!("the command is still draining");
            };
            reading.until = passed();
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(0))),
                "the deadline passed with bytes ready, and the exit came"
            );
            drop(sender);
        }

        /// How long the test waits for a pipe to be reported broken: a guard against a read end that is never closed, not a
        /// time any test relies on.
        const BROKEN_WITHIN: Duration = Duration::from_secs(10);

        #[tokio::test]
        async fn a_pipe_closed_at_the_deadline_gives_whoever_still_writes_the_broken_pipe() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(0))),
                "the deadline had passed, so the reading ended with the exit, and the read end with it"
            );
            // A write fails once no process holds a read end. The tests run in parallel and start `sh`, and a child that
            // is between its fork and its exec holds a copy of the read end (`Pipe`), so the writer is told at that exec
            // at the latest: the test waits for the fact, not for a length of time. A command that kept its read end is
            // never told.
            let told = async {
                loop {
                    match sender.write_all(b"x").await {
                        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return,
                        Err(error) => panic!("a write failed in another way: {error}"),
                        Ok(()) => sleep(Duration::from_millis(1)).await,
                    }
                }
            };
            tokio::time::timeout(BROKEN_WITHIN, told)
                .await
                .expect("the writer was told within 10 s that the pipe is broken: the command kept its read end");
        }

        // The inputs of a live command are the main process's exit and the pipe: bytes, or the end of the output. The
        // exit is ready with bytes, with the end of the output, or alone; the tests below are each order of them.

        #[tokio::test]
        async fn bytes_alone_are_read_and_the_command_stays_alive() {
            let mut held = Held::new().await;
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
            let mut held = Held::new().await;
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
            assert!(
                matches!(held.command.phase, Phase::Exited(_)),
                "the pipe was closed already, so there is nothing to drain"
            );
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
            let mut held = Held::new().await;
            held.let_it_exit();
            let Seen::Reaped(status) = held.watch().await else {
                panic!("the process exited and nothing else is ready");
            };
            held.reap(status);
            assert!(
                matches!(&held.command.phase, Phase::Draining(_)),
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
            let mut held = Held::new().await;
            held.write(b"late\n").await;
            held.close_output();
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
            let mut held = Held::new().await;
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

        // `end` and the process's own exit are the same pair, and `end` says which it met first.

        #[tokio::test]
        async fn ending_a_command_whose_process_has_not_exited_reports_the_terminate() {
            let mut held = Held::new().await;
            held.close_output();
            assert_eq!(
                held.command.end_group().await,
                Ok(EndOutcome::Signalled),
                "the process was running, so the end signalled it"
            );
            assert!(
                matches!(held.command.phase, Phase::Draining(_)),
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
            let mut held = Held::new().await;
            held.close_output();
            held.exited().await;
            assert_eq!(
                held.command.end_group().await,
                Ok(EndOutcome::AlreadyExited),
                "the process ended before the end was asked for, though nothing had collected it"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(Event::Exited(ExitReport::Code(1))),
                "the exit the process chose, not the terminate that came after it"
            );
        }

        #[tokio::test]
        async fn ending_a_command_whose_output_is_being_read_out_keeps_its_own_exit_and_its_bytes()
        {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"left\n").await.expect("the write");
            drop(sender);
            let mut command = draining(ExitReport::Code(7), receiver, far());
            assert_eq!(
                command.end_group().await,
                Ok(EndOutcome::AlreadyExited),
                "the process was reaped before the end came, so the end has nothing to signal"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(b"left\n".to_vec())),
                "the bytes that were being read out still come"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Exited(ExitReport::Code(7))),
                "and the exit is the command's own, with its code"
            );
        }

        #[tokio::test]
        async fn dropping_a_command_that_waits_for_its_process_kills_the_group() {
            let mut held = Held::new().await;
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
        async fn ending_a_command_that_is_exited_or_delivered_signals_nothing_and_succeeds() {
            let mut gone = exited(ExitReport::Signal(15));
            assert_eq!(
                gone.end_group().await,
                Ok(EndOutcome::AlreadyExited),
                "the process is gone and its group with it"
            );
            assert_eq!(
                next(&mut gone).await,
                Ok(Event::Exited(ExitReport::Signal(15))),
                "ending it did not take its exit away"
            );
            assert_eq!(
                gone.end_group().await,
                Ok(EndOutcome::AlreadyExited),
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
