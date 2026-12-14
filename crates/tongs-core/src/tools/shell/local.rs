//! `LocalExecutor`: a child of this process in its own process group (design §7.4).
//!
//! Output comes through one pipe that both stdout and stderr write to, so the bytes arrive in exactly the order the
//! command wrote them. The group, not just the child, is what ends: a guard kills it when the command is dropped, so a
//! grandchild cannot outlive a cancelled call. A command's whole life is one enum, `Phase`: the main process is alive
//! or reaped, the pipe open or closed, any left-behind group cleared, and the exit is handed over last. The group is
//! killed at the reap and kept past it only while `killpg` still reports live members (disarmed on `ESRCH`/`EPERM`,
//! bounded by `DRAIN_WAIT`), so the exit is reported only after the group is empty. The exit says whether there was
//! anything left in the group to end ([`LeftBehind`]): one look, taken at the reap, before the kill.
//!
//! What the command wrote is never lost to load. After the reap, bytes already in the pipe are always read, whatever the
//! clock says, up to a budget of bytes that no command that exited can exceed; the clock governs only the wait for the
//! end of an empty pipe, a deadline fixed at the reap. So a writer that left the group cannot hold a command open, and
//! when reading stops with the pipe still held the exit says so ([`OutputEnd::HeldOpen`](super::OutputEnd::HeldOpen)). No
//! `unsafe` is written here (R1): the pipe is tokio's, the signal is `nix`'s.
//!
//! Unix only for now. Elsewhere `spawn` returns [`ExecError::Unsupported`] by name: ending a process tree on Windows
//! needs a job object, and the crate that wraps one is a dependency this round did not add.

use super::executor::{ExecError, ExecRequest, Executor, RunningCommand};
#[cfg(target_os = "linux")]
use super::sandbox::Confine;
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
        #[cfg(target_os = "linux")]
        {
            Box::pin(async move { launch(request, self.grace).await })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Box::pin(async move { start(request, self.grace) })
        }
    }
}

/// Starts `request`: in place, or, for a command that Landlock confines, from a thread made for it (the restriction
/// binds the thread it is applied to and what that thread starts, so it must not be one the host goes on using).
#[cfg(target_os = "linux")]
async fn launch(
    request: &ExecRequest,
    grace: Millis,
) -> Result<Box<dyn RunningCommand>, ExecError> {
    if let Confine::Work(work) = &request.confine {
        let work = std::sync::Arc::clone(work);
        return confined::start_on_thread(request, grace, move || {
            crate::tools::shell::sandbox::restrict_this_thread(&work)
        })
        .await;
    }
    start(request, grace)
}

/// The Linux route of a confined command: a thread of its own restricts itself and starts the command.
#[cfg(target_os = "linux")]
mod confined {
    use std::io;

    use tokio::runtime::Handle;
    use tokio::sync::oneshot;

    use super::{ExecError, ExecRequest, Millis, RunningCommand, start};
    use crate::tools::shell::sandbox::SandboxError;

    /// Starts `request` with `restrict` applied to the thread that starts it.
    ///
    /// The thread enters the caller's runtime for the spawn (tokio registers a child with the runtime it finds), runs
    /// `restrict` on itself, starts the command through [`start`], hands the running command over and ends. Its result is
    /// the one message it sends; the join afterwards waits for a return, not for work.
    ///
    /// # Cancel safety
    ///
    /// Dropped before it resolves, the thread still finishes. A command it started is dropped with the message that finds
    /// no receiver, and dropping a running command ends its whole group, so nothing is left running.
    pub(super) async fn start_on_thread(
        request: &ExecRequest,
        grace: Millis,
        restrict: impl FnOnce() -> Result<(), SandboxError> + Send + 'static,
    ) -> Result<Box<dyn RunningCommand>, ExecError> {
        let io = |op| {
            move |error: io::Error| ExecError::Io {
                op,
                kind: error.kind(),
            }
        };
        let runtime = Handle::try_current().map_err(|_| ExecError::Io {
            op: "find the runtime",
            kind: io::ErrorKind::Other,
        })?;
        let (sender, receiver) = oneshot::channel();
        let request = request.clone();
        let thread = std::thread::Builder::new()
            .name("tongs-confine".to_owned())
            .spawn(move || {
                let _inside = runtime.enter();
                let started = restrict()
                    .map_err(ExecError::Sandbox)
                    .and_then(|()| start(&request, grace));
                // R4 reason: a caller that was dropped is gone; the command comes back in the error and is dropped here,
                // which ends its group.
                sender.send(started).ok();
            })
            .map_err(io("start the confining thread"))?;
        let started = receiver.await.map_err(|_| ExecError::Io {
            op: "wait for the confining thread",
            kind: io::ErrorKind::BrokenPipe,
        })?;
        if thread.join().is_err() {
            return Err(ExecError::Io {
                op: "end the confining thread",
                kind: io::ErrorKind::Other,
            });
        }
        started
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
    use tokio::time::{Instant, sleep, sleep_until, timeout};

    use super::{BoxFuture, Millis};
    use crate::tools::shell::executor::{
        EndOutcome, Event, ExecEnv, ExecError, ExecRequest, ExitReport, LeftBehind, OutputEnd,
        RunningCommand,
    };

    /// One read from the pipe.
    const READ_CHUNK: usize = 8 * 1024;

    /// How long after the main process was reaped an empty pipe is waited on for its end, in total: the deadline is
    /// fixed at the reap and a wait never renews it. The clock governs only that wait; bytes already in the pipe are
    /// read whatever it says ([`DRAIN_ROOM`]). Only a process that left the group (`setsid`) can still hold the pipe
    /// open then, and one that keeps writing would hold the call for ever if every wait began a window of its own.
    // PIN(2026-12-10): design value, kept from the per-read window it replaces (PIN 2026-12-09). The group is killed at
    // the reap and the kernel closes every descriptor of a killed group within milliseconds, so what the group wrote is
    // in the pipe long before 300 ms have passed; what a writer outside the group adds after that is not the command's.
    const DRAIN_WAIT: Duration = Duration::from_millis(300);

    /// How many bytes are read out of the pipe after the main process was reaped, in total: a count, never a clock,
    /// bounds the reading of bytes that are already there.
    // PIN(2026-12-10): [d] design value: bytes already in the pipe are always read, so the budget must hold everything
    // a command that exited could have left. [r: pipe(7)] A pipe holds 16 pages by default (64 KiB on 4 KiB pages, 1 MiB
    // on 64 KiB pages) and a process may resize it up to `/proc/sys/fs/pipe-max-size`, 1 MiB by default; macOS pipes
    // hold at most 64 KiB. So 1 MiB is the largest pipe an unprivileged command can have left full, and past it the
    // writer is not a command that exited but a process outside the group that keeps writing, which the exit then
    // reports ([`OutputEnd::HeldOpen`]).
    const DRAIN_ROOM: Room = Room::of(1 << 20);

    /// How often a terminated group is looked at while it winds down.
    const POLL: Duration = Duration::from_millis(10);

    pub(super) fn start(
        request: &ExecRequest,
        grace: Millis,
    ) -> Result<Box<dyn RunningCommand>, ExecError> {
        if request.argv.is_empty() {
            return Err(ExecError::EmptyCommand);
        }
        let argv = request
            .confine
            .command_line(&request.argv)
            .map_err(ExecError::Sandbox)?;
        let (program, arguments) = argv.split_first().ok_or(ExecError::EmptyCommand)?;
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
            command.args(arguments).current_dir(request.cwd.as_path());
            match &request.env {
                ExecEnv::Only(only) => {
                    command.env_clear().envs(only.vars());
                }
                ExecEnv::Held(held) => {
                    command.env_clear().envs(held.vars());
                }
                ExecEnv::Inherited => {}
            }
            if let Some(temp) = request.confine.temp() {
                command.env("TMPDIR", temp);
            }
            command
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
            room: DRAIN_ROOM,
        }))
    }

    /// The process group of a command, named by its leader's id. Dropping an armed `Group` sends `SIGKILL` to it. At
    /// the reap (`Alive::reaped`), a group with no remaining member is disarmed at once (`pgid = None`) without a
    /// redundant signal; a group that still has live members receives an initial `SIGKILL` immediately and is carried
    /// into `Draining` or `Clearing` so `POLL` ticks can re-kill any grandchild that was mid-fork when the first signal
    /// ran (observed on macOS XNU with nested background subshells). The first `ESRCH`/`EPERM` from `kill_once` disarms
    /// `Group` permanently, and re-killing is bounded by `DRAIN_WAIT`, so no freed group id is signalled after it empties.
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
    /// The only windows between the last member's exit and a `SIGKILL` are bounded and short:
    ///
    /// - `Draining` / `Clearing` after a reap with live members: every `POLL` (10 ms, up to `DRAIN_WAIT`) either finds
    ///   a member still alive (holding the id) or sees `ESRCH`/`EPERM` and disarms `Group` at once; if the phase is
    ///   dropped before `POLL`, `Drop` fires one `SIGKILL` within milliseconds of the last confirmed live check.
    /// - `Process::terminate` returning: its last look at the group (signal 0, every `POLL`) found it empty (disarmed at
    ///   `reaped`), or the grace ran out with members alive, which hold the id.
    /// - The `end` future dropped inside `terminate`, or a status that could not be read: the phase stays `Alive` and
    ///   the kill comes when the command is dropped. The tool drops the command with its call, at once. A host that
    ///   cuts `end` off and keeps the command drops it whenever it likes, and that is the one window that is not short.
    ///
    /// The harm of a hit is one SIGKILL to a process group of the same user, and it needs a full id-space wrap inside
    /// that window. That is accepted: closing it completely means keeping the leader unreaped until the group is empty
    /// (`waitid` with `WNOWAIT`) or holding a pidfd, and std and tokio offer neither without `unsafe`.
    struct Group {
        pgid: Option<Pid>,
    }

    impl Group {
        /// The group `child` leads: it was started with `process_group(0)`, so the group's id is its own.
        fn of(child: &Child) -> Result<Self, ExecError> {
            child
                .id()
                .and_then(group_id)
                .map(|pgid| Self { pgid: Some(pgid) })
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
            let Some(pgid) = self.pgid else {
                return Ok(false);
            };
            match killpg(pgid, signal) {
                Ok(()) => Ok(true),
                Err(Errno::ESRCH | Errno::EPERM) => Ok(false),
                Err(errno) => Err(ExecError::Io {
                    op: "signal the process group",
                    kind: io::Error::from(errno).kind(),
                }),
            }
        }

        /// Sends `SIGKILL` to the group; returns `true` if any member received it, or disarms the handle and returns
        /// `false` once the group is empty (`ESRCH`/`EPERM`), so a freed pgid is never signalled again.
        fn kill_once(&mut self) -> Result<bool, ExecError> {
            let alive = self.signal(Some(Signal::SIGKILL))?;
            if !alive {
                self.pgid = None;
            }
            Ok(alive)
        }

        /// Transfers ownership of the live group handle (leaving `self` disarmed).
        fn take(&mut self) -> Option<Self> {
            self.pgid.take().map(|pgid| Self { pgid: Some(pgid) })
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            // Nobody can handle a failure here and the group is the thing being removed: a failed kill means it is
            // already gone.
            if let Some(pgid) = self.pgid.take() {
                killpg(pgid, Signal::SIGKILL).ok();
            }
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
        ///
        /// # Why it ends
        ///
        /// The first wait is bounded by `grace`. The wait after the kill is not, and ends because SIGKILL cannot be
        /// caught, blocked or ignored: the kernel tears the process down and `wait` returns once it has, whatever the
        /// process was doing. The one process it does not reach is one in uninterruptible sleep (a read on a file system
        /// whose server is gone): the kill stays pending until that call returns, and `wait` lasts as long. That is a
        /// state of the machine and nothing this executor can send ends it; a bound here would only turn the stuck
        /// call into an error while the process is still there, and no test can make such a process, so none is added.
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
                // The grace is over and the main process still runs: kill the group, then collect the process. This
                // wait has no bound of its own, and ends (see `terminate`).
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
    /// - `Draining`: the main process is gone and its group received an initial `SIGKILL`; what it wrote is read out,
    ///   and if the group still had live members (`group: Some(...)`), `POLL` ticks re-kill until `ESRCH`/`EPERM`
    ///   disarms it. Holds the exit, whether anything was left in the group, the read end, the optional live group, the
    ///   deadline of the wait for the end, and the room (bytes that may still be read).
    /// - `Clearing`: the output is done (`Closed` or `HeldOpen`), but the group still had an armed handle; re-kills on
    ///   `POLL` until `ESRCH`/`EPERM` disarms it or `until` passes, then hands over `Exited`.
    /// - `Exited`: the exit and how the output ended, to be handed over.
    /// - `Delivered`: nothing.
    ///
    /// The pipe and any still-live group are handed over to the next phase while the old phase (and child) is dropped
    /// by the assignment of the new one. The phase is not taken out of `Running` while a call awaits, which is what
    /// keeps `next` and `end` cancel safe.
    ///
    /// The exit and the end of the output can come in either order, and each has its path: the exit first reaps the
    /// process and reads the pipe out (`Draining`), the end of the output first closes the pipe and goes on waiting.
    /// Both ready at one poll, the exit wins (`Alive::watch` looks at it first). `end` and the process's own exit are
    /// the same pair: the exit is the command's own when the process had already exited at `end`'s look, and the end's
    /// when it had not ([`EndOutcome`]). Every order gives the same events: the bytes, then the exit, once.
    ///
    /// In `Draining` the inputs of one step are what is in the pipe and the clock, and the winner is named: what is in
    /// the pipe is always read first, whatever the clock says. The three ways out are the end of the output
    /// ([`OutputEnd::Closed`]), the deadline passing over an empty pipe that is still held, and the room being spent
    /// (the last two [`OutputEnd::HeldOpen`]). The read end is dropped with the phase; if the group handle is still
    /// armed, the next phase is `Clearing`, otherwise `Exited`.
    ///
    /// | in `Draining`, one step sees | and becomes |
    /// |---|---|
    /// | bytes, room left | `Draining`, the bytes handed over, the room smaller |
    /// | bytes that use the last of the room | `Clearing` (if group armed) or `Exited`, `HeldOpen`, the bytes handed over |
    /// | the end of the output (bytes first if there are any) | `Clearing` (if group armed) or `Exited`, `Closed` |
    /// | nothing to read, the pipe held, the deadline passed | `Clearing` (if group armed) or `Exited`, `HeldOpen` |
    /// | nothing to read, the pipe held, the deadline not passed | the same step, once the pipe is readable, `POLL` re-kills a live group, or the deadline passes |
    /// | a failed read | `Draining` as it was, the failure returned |
    enum Phase {
        Alive(Alive),
        Draining(Draining),
        /// The output is finished (`Closed` or `HeldOpen`), and the group still has an armed handle after the initial
        /// `SIGKILL`: re-kills on [`POLL`] until the group is empty (closing the macOS XNU mid-fork window where a
        /// grandchild enters the group just after the first signal) or `until` passes.
        Clearing {
            exit: ExitReport,
            output: OutputEnd,
            left: LeftBehind,
            group: Group,
            until: Instant,
        },
        Exited {
            exit: ExitReport,
            output: OutputEnd,
            left: LeftBehind,
        },
        Delivered,
    }

    /// The main process has not been reaped. Its group is live.
    struct Alive {
        process: Process,
        pipe: Pipe,
    }

    /// The main process was reaped as `exit` and what it left in its group was killed. What it wrote is read until the
    /// end of the output, whatever the clock says; an empty pipe that is still held is waited on until `until`, and
    /// at most `room` more bytes are read. While `group` is `Some`, a live member may still have missed the first
    /// `SIGKILL` (for example a grandchild mid-fork on macOS XNU), so `POLL` ticks re-kill until `ESRCH`/`EPERM`
    /// disarms it.
    struct Draining {
        exit: ExitReport,
        /// Whether anything was in the group to be killed.
        left: LeftBehind,
        reader: Receiver,
        group: Option<Group>,
        until: Instant,
        room: Room,
    }

    /// How many more bytes of the output are read once the main process is gone: at least one, because a read into an
    /// empty buffer returns 0, which a reader takes for the end of the output.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Room(usize);

    impl Room {
        /// A room of `bytes`, or of one byte when `bytes` is 0.
        const fn of(bytes: usize) -> Self {
            Self(if bytes == 0 { 1 } else { bytes })
        }

        /// How much of a buffer of `len` bytes one read may fill.
        fn within(self, len: usize) -> usize {
            self.0.min(len)
        }

        /// The room that is left after `count` bytes were read, `None` when no byte may be read any more.
        fn after(self, count: usize) -> Option<Self> {
            self.0.checked_sub(count).filter(|left| *left > 0).map(Self)
        }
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
        /// These bytes used the last of the room: the output was not seen to end.
        Spent(usize),
        /// The pipe was empty and still held when the deadline passed.
        Expired,
    }

    /// What a wait on an empty pipe ended with.
    enum More {
        /// The pipe is readable: bytes came, or the output ended.
        Readable,
        /// Time to re-signal a live process group that may have caught a mid-fork child after the first kill.
        Poll,
        Failed(io::ErrorKind),
        /// The deadline passed first.
        Deadline,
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

        /// The transition out of `Alive`: the main process ended as `exit`, and what it left is read, waiting for the end
        /// of an empty pipe until `until` and reading at most `room` bytes. Returns the phase that takes its place;
        /// replacing the phase with it drops this one, and the drop kills what the process left in its group. Call it
        /// only to replace the phase. A pipe that was closed already is an output that ended.
        ///
        /// The exit says what the process left in its group, by one look taken here: the leader is reaped and nothing
        /// has been signalled, so whoever else is in the group is a process the command started ([`LeftBehind`]). The
        /// look is a `kill` of signal 0 to the group, so a member that ended and was not collected yet counts as one
        /// on Linux (macOS answers `EPERM` for it, which is read as none): the exit then says a process was stopped
        /// that had already ended by itself, which errs towards saying more, never less. A look that fails for another
        /// reason is the call's error, and the group is still killed when the command is dropped.
        fn reaped(
            &mut self,
            exit: ExitReport,
            until: Instant,
            room: Room,
        ) -> Result<Phase, ExecError> {
            let left = if self.process.group.signal(None)? {
                LeftBehind::Running
            } else {
                LeftBehind::Nothing
            };
            // Send the initial SIGKILL at the reap (no await before it), and keep the handle only if the group had
            // live members: on macOS (XNU), a grandchild mid-fork in a background subshell can enter the group right
            // after one SIGKILL and keep the pipe open; re-killing on POLL until ESRCH/EPERM disarms the handle
            // closes that window without ever signalling a freed pgid.
            let group = if left == LeftBehind::Running && self.process.group.kill_once()? {
                self.process.group.take()
            } else {
                let _ = self.process.group.take();
                None
            };
            Ok(match self.pipe.hand_over() {
                Pipe::Open(reader) => Phase::Draining(Draining {
                    exit,
                    left,
                    reader,
                    group,
                    until,
                    room,
                }),
                Pipe::Closed => match group {
                    Some(group) => Phase::Clearing {
                        exit,
                        output: OutputEnd::Closed,
                        left,
                        group,
                        until,
                    },
                    None => Phase::Exited {
                        exit,
                        output: OutputEnd::Closed,
                        left,
                    },
                },
            })
        }
    }

    /// One `read(2)` on the read end, made now: the kernel's answer for the pipe at this moment. A read through the
    /// runtime (`Receiver::try_read`) answers `WouldBlock` from its cache of readiness, without a system call, until its
    /// driver has run since the bytes were written, so it can say "empty" about a pipe that holds bytes or is closed.
    /// The descriptor is non-blocking, so an empty pipe that is held is `WouldBlock` and a closed one is 0.
    fn read_now(reader: &Receiver, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match nix::unistd::read(reader, buffer) {
                Err(Errno::EINTR) => {}
                result => return result.map_err(io::Error::from),
            }
        }
    }

    impl Draining {
        /// One step of reading the pipe out: the next bytes, the end of the output, or the deadline over an empty pipe
        /// that is still held. What is in the pipe is read at once, whatever the clock says: the clock governs only the
        /// wait for more once the pipe is empty. So the winner of bytes already there and a deadline that has passed is
        /// the bytes, by the order of the steps (the pipe is looked at first, then the clock), and a command whose output
        /// the host collects late loses none of it.
        ///
        /// A count, not a clock, bounds the bytes: `room` is spent by what is read, so a writer that keeps the pipe
        /// full cannot keep the call open. The clock is read here, in the step that waits, and never in a transition.
        ///
        /// What the step reports is a fact of the pipe, read from the kernel at the moment of the look ([`read_now`]),
        /// never from the runtime's cache of readiness: that cache says "empty" until the runtime's driver has run
        /// since the bytes were written, so a starved runtime whose clock had passed would otherwise cut, or call
        /// held, a pipe that holds bytes or is closed, by scheduling. The runtime's readiness only wakes the step
        /// ([`Self::more`]), and when the deadline rings the verdict is one more look: bytes are handed over (the room
        /// still bounds them), the end is the end, and only an empty pipe that is held is [`Drained::Expired`].
        ///
        /// # Cancel safety
        ///
        /// Cancel safe: bytes are taken from the pipe in one synchronous step that is followed by no await, so a
        /// dropped step has taken none.
        async fn read(&mut self, chunk: &mut [u8]) -> Result<Drained, ExecError> {
            let Some(buffer) = chunk
                .get_mut(..self.room.within(chunk.len()))
                .filter(|buffer| !buffer.is_empty())
            else {
                return Ok(Drained::Read(Read::Failed(io::ErrorKind::InvalidInput)));
            };
            loop {
                if let Some(drained) = self.take(buffer) {
                    return Ok(drained);
                }
                match self.more().await {
                    More::Readable => {}
                    More::Poll => {
                        if let Some(group) = self.group.as_mut()
                            && !group.kill_once()?
                        {
                            self.group = None;
                        }
                    }
                    More::Failed(kind) => return Ok(Drained::Read(Read::Failed(kind))),
                    More::Deadline => return Ok(self.take(buffer).unwrap_or(Drained::Expired)),
                }
            }
        }

        /// What is in the pipe now, without waiting: bytes, the end of the output, a failure, or `None` for a pipe that
        /// is empty and still held. A read that uses the last of the room is [`Drained::Spent`]. It is one `read(2)` on
        /// the descriptor ([`read_now`]), preceded by dropping the runtime's cached readiness, so that a wait that
        /// follows an empty look wakes on bytes that arrive after it.
        fn take(&mut self, buffer: &mut [u8]) -> Option<Drained> {
            self.forget_readiness();
            match read_now(&self.reader, buffer) {
                Ok(0) => Some(Drained::Read(Read::Closed)),
                Ok(count) => Some(match self.room.after(count) {
                    Some(room) => {
                        self.room = room;
                        Drained::Read(Read::Bytes(count))
                    }
                    None => Drained::Spent(count),
                }),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
                Err(error) => Some(Drained::Read(Read::Failed(error.kind()))),
            }
        }

        /// Drops the readiness the runtime has cached for the pipe. [`Self::more`] waits on that cache and the look
        /// does not read it, so a cache that stays set (the runtime clears it only through its own reads) would wake
        /// every wait at once. Clearing comes before the look: bytes that arrive after it raise the readiness again,
        /// and bytes that arrived before it are seen by the look.
        fn forget_readiness(&self) {
            // Either answer is the point: the runtime clears a set cache when the closure says WouldBlock, and answers
            // WouldBlock itself, without calling it, when the cache is empty.
            match self
                .reader
                .try_io(|| Err::<(), io::Error>(io::ErrorKind::WouldBlock.into()))
            {
                Ok(()) | Err(_) => {}
            }
        }

        /// Waits until the runtime reports the pipe readable or the deadline passes: a wake-up, not a verdict. Both
        /// outcomes are followed by a look at the pipe ([`Self::take`]), which is what decides. The pipe is polled
        /// before the deadline at every poll, so the common order is the bytes first.
        async fn more(&self) -> More {
            let mut readable = pin!(self.reader.readable());
            let mut deadline = pin!(sleep_until(self.until));
            let mut rekill = pin!(async {
                if self.group.is_some() {
                    sleep(POLL).await;
                } else {
                    std::future::pending::<()>().await;
                }
            });
            poll_fn(|cx| {
                if let Poll::Ready(ready) = readable.as_mut().poll(cx) {
                    return Poll::Ready(match ready {
                        Ok(()) => More::Readable,
                        Err(error) => More::Failed(error.kind()),
                    });
                }
                if deadline.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(More::Deadline);
                }
                rekill.as_mut().poll(cx).map(|()| More::Poll)
            })
            .await
        }

        /// The transition out of `Draining`: the output ended (`Closed`), or reading stopped with it still held
        /// (`HeldOpen`). Replacing the phase drops this one and the read end with it, so whoever still writes gets the
        /// broken pipe. If the group handle is still armed, hands it to `Phase::Clearing` so any mid-fork survivor (for
        /// example a redirected-stdio background subshell on macOS XNU) is killed before the exit is reported.
        fn finished(&mut self, output: OutputEnd) -> Phase {
            match self.group.take() {
                Some(group) => Phase::Clearing {
                    exit: self.exit,
                    output,
                    left: self.left,
                    group,
                    until: self.until,
                },
                None => Phase::Exited {
                    exit: self.exit,
                    output,
                    left: self.left,
                },
            }
        }
    }

    /// A command that was started.
    struct Running {
        phase: Phase,
        /// How long `end` waits for the process after terminate, before the kill.
        grace: Duration,
        /// How long an empty output is waited on for its end once its process is gone ([`DRAIN_WAIT`] as started; a
        /// test passes its own, so none waits out the real window).
        drain: Duration,
        /// How many bytes are read once its process is gone ([`DRAIN_ROOM`] as started; a test passes its own).
        room: Room,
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

    /// The deadline of a wait that starts now. The clock is read here, where a reap is seen, and handed to the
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
                            self.phase =
                                alive.reaped(exit_of(status)?, until(self.drain), self.room)?;
                        }
                    },
                    Phase::Draining(draining) => match draining.read(&mut chunk).await? {
                        Drained::Read(Read::Bytes(count)) => return output(&chunk, count),
                        Drained::Read(Read::Failed(kind)) => return Err(unreadable(kind)),
                        Drained::Read(Read::Closed) => {
                            self.phase = draining.finished(OutputEnd::Closed);
                        }
                        Drained::Spent(count) => {
                            self.phase = draining.finished(OutputEnd::HeldOpen);
                            return output(&chunk, count);
                        }
                        Drained::Expired => self.phase = draining.finished(OutputEnd::HeldOpen),
                    },
                    Phase::Clearing {
                        exit,
                        output,
                        left,
                        group,
                        until,
                    } => {
                        if !group.kill_once()? || Instant::now() >= *until {
                            self.phase = Phase::Exited {
                                exit: *exit,
                                output: *output,
                                left: *left,
                            };
                        } else {
                            let wake = (*until).min(Instant::now() + POLL);
                            sleep_until(wake).await;
                        }
                    }
                    Phase::Exited {
                        exit,
                        output: end,
                        left,
                    } => {
                        let event = Event::Exited {
                            exit: *exit,
                            output: *end,
                            left: *left,
                        };
                        self.phase = Phase::Delivered;
                        return Ok(event);
                    }
                    Phase::Delivered => return Err(ExecError::Finished),
                }
            }
        }

        async fn end_group(&mut self) -> Result<EndOutcome, ExecError> {
            match &mut self.phase {
                Phase::Alive(alive) => {
                    // The exit is looked at once before anything is signalled, and that look names the winner
                    // (`EndOutcome`): a process that ended before this call, and was not collected yet, keeps its own
                    // exit; one that ends after it, by the signal or just before the signal lands, is the end's.
                    if let Some(exit) = alive.process.exit_so_far()? {
                        self.phase = alive.reaped(exit, until(self.drain), self.room)?;
                        return Ok(EndOutcome::AlreadyExited);
                    }
                    let exit = alive.process.terminate(self.grace).await?;
                    self.phase = alive.reaped(exit, until(self.drain), self.room)?;
                    Ok(EndOutcome::Signalled)
                }
                // The main process is already reaped (and its group killed or clearing).
                Phase::Draining(_)
                | Phase::Clearing { .. }
                | Phase::Exited { .. }
                | Phase::Delivered => Ok(EndOutcome::AlreadyExited),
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

        /// The event of a command that exited as `exit` with its output read to the end and nothing left in its group.
        fn closed(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::Closed,
                left: LeftBehind::Nothing,
            }
        }

        /// The event of a command that exited as `exit` with its output read to the end, a process it started still in
        /// its group.
        fn closed_leaving(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::Closed,
                left: LeftBehind::Running,
            }
        }

        /// The event of a command that exited as `exit` and whose output was cut while something still held it.
        fn held_open(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::HeldOpen,
                left: LeftBehind::Nothing,
            }
        }

        /// Polls `future` once; whether it finished in that poll.
        async fn finished_at_once<F: Future + ?Sized>(future: std::pin::Pin<&mut F>) -> bool {
            tokio::select! {
                biased;
                _ = future => true,
                () = ready(()) => false,
            }
        }

        /// A fork copies every descriptor of the process into the child until its exec, so a child another test is
        /// starting holds a copy of the write end of a pipe this test has just made, and the pipe is held for as long as
        /// the copy lives: the kernel then says "held", and says it truly. A test that needs a pipe whose writer is
        /// closed makes it while holding this lock (`closed_with`), and the one place a test starts a process holds it
        /// for the start (`Held::running`), so the two never interleave. Which test forks first is not what a test
        /// asserts on.
        static FORKS: std::sync::Mutex<()> = std::sync::Mutex::new(());

        /// Takes [`FORKS`]. A guard whose holder panicked is as good as any other: the lock guards no data.
        fn forks() -> std::sync::MutexGuard<'static, ()> {
            FORKS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        /// The read end of a pipe whose writer wrote `bytes` and closed, and which no process outside the test holds:
        /// made in one step with no await, under [`FORKS`]. The write is blocking, so `bytes` fit the pipe.
        fn closed_with(bytes: &[u8]) -> Receiver {
            let reader = {
                let _forks = forks();
                let (reader, mut writer) = std::io::pipe().expect("a pipe");
                std::io::Write::write_all(&mut writer, bytes).expect("the write");
                reader
            };
            Receiver::from_owned_fd(OwnedFd::from(reader)).expect("a read end")
        }

        /// The read end of a pipe whose writer wrote `bytes` and keeps the pipe open, and the writer.
        fn held_with(bytes: &[u8]) -> (Receiver, std::io::PipeWriter) {
            let (reader, mut writer) = std::io::pipe().expect("a pipe");
            std::io::Write::write_all(&mut writer, bytes).expect("the write");
            let receiver = Receiver::from_owned_fd(OwnedFd::from(reader)).expect("a read end");
            (receiver, writer)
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
                Self::running("sleep 300 & echo up >&2; read line").await
            }

            /// A live command that runs `script` under `sh`, which says `up` on its standard error when it is ready for
            /// the test to go on and then waits on its input until the test drops it.
            async fn running(script: &str) -> Self {
                let (writer, reader) = pipe().expect("a pipe");
                // The shell says on its standard error, which only this test reads, that its sleeper is started.
                let (started, mut said) = pipe().expect("a pipe for the shell to say it started");
                let mut process = Command::new("/bin/sh");
                process
                    .args(["-c", script])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::from(
                        started.into_blocking_fd().expect("the write end"),
                    ))
                    .process_group(0)
                    .kill_on_drop(true);
                let mut child = {
                    let _forks = forks();
                    process.spawn().expect("sh starts")
                };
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
                        room: DRAIN_ROOM,
                    },
                    writer: Some(writer),
                    input,
                }
            }

            fn alive(&mut self) -> &mut Alive {
                match &mut self.command.phase {
                    Phase::Alive(alive) => alive,
                    Phase::Draining(_)
                    | Phase::Clearing { .. }
                    | Phase::Exited { .. }
                    | Phase::Delivered => {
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
                let room = self.command.room;
                let alive = self.alive();
                self.command.phase = alive
                    .reaped(exit, until, room)
                    .expect("one look at the group cannot fail here");
            }
        }

        /// A command whose process is gone and whose output is read, waiting on an empty pipe until `until`.
        fn draining(exit: ExitReport, reader: Receiver, until: Instant) -> Running {
            draining_with_room(exit, reader, until, DRAIN_ROOM)
        }

        /// The same, with `room` bytes that may still be read.
        fn draining_with_room(
            exit: ExitReport,
            reader: Receiver,
            until: Instant,
            room: Room,
        ) -> Running {
            Running {
                phase: Phase::Draining(Draining {
                    exit,
                    left: LeftBehind::Nothing,
                    reader,
                    group: None,
                    until,
                    room,
                }),
                grace: Duration::ZERO,
                drain: Duration::ZERO,
                room,
            }
        }

        /// A command whose process is gone and whose output is over: only its exit is left.
        fn exited(exit: ExitReport) -> Running {
            Running {
                phase: Phase::Exited {
                    exit,
                    output: OutputEnd::Closed,
                    left: LeftBehind::Nothing,
                },
                grace: Duration::ZERO,
                drain: Duration::ZERO,
                room: DRAIN_ROOM,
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

        // The inputs of one step of a draining command are what is in the pipe (bytes, or the end of the output) and the
        // clock (the deadline over or not). The winner is named: what is in the pipe is read first, whatever the clock
        // says, and the clock decides only the wait on an empty pipe that is still held. `passed()` is a deadline that
        // is over before the first read, which is what a host sees that was starved for the whole window after the
        // reap. The room, not the clock, bounds the bytes that are read.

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
                Ok(closed(ExitReport::Code(7))),
                "the end of the output is the exit, and the output is closed"
            );
            assert_eq!(
                next(&mut command).await,
                Err(ExecError::Finished),
                "nothing follows the exit"
            );
        }

        #[tokio::test]
        async fn bytes_in_the_pipe_are_all_read_whatever_the_clock_says_and_then_the_end() {
            // More than one read's worth, so the reads after the first are made with the deadline long over as well.
            let written: Vec<u8> = (0..3 * READ_CHUNK + 5)
                .map(|n| b'a' + u8::try_from(n % 26).expect("under 26"))
                .collect();
            let receiver = closed_with(&written);
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            let mut read = Vec::new();
            loop {
                match next(&mut command).await {
                    Ok(Event::Output(bytes)) => read.extend(bytes),
                    Ok(event) => {
                        assert_eq!(
                            event,
                            closed(ExitReport::Code(0)),
                            "after the bytes comes the end of the output, which no clock decides"
                        );
                        break;
                    }
                    Err(error) => panic!("the next event failed: {error}"),
                }
            }
            assert_eq!(
                read, written,
                "every byte the command wrote was read, in order, though the deadline was over at the first read"
            );
            assert_eq!(
                next(&mut command).await,
                Err(ExecError::Finished),
                "and nothing follows the exit"
            );
        }

        #[tokio::test]
        async fn the_end_of_the_output_is_the_end_also_when_the_deadline_has_passed() {
            let receiver = closed_with(b"");
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            assert_eq!(
                next(&mut command).await,
                Ok(closed(ExitReport::Code(0))),
                "nobody holds the pipe: the output is closed, and the passed deadline did not make it held"
            );
        }

        #[tokio::test]
        async fn an_empty_pipe_that_is_still_held_when_the_deadline_has_passed_is_reported_held_open()
         {
            let (sender, receiver) = pipe().expect("a pipe");
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            assert_eq!(
                next(&mut command).await,
                Ok(held_open(ExitReport::Code(0))),
                "someone outside the group holds the pipe and has written nothing: the exit says the output was cut"
            );
            assert!(
                matches!(command.phase, Phase::Delivered),
                "the read end was given up with the pipe, and the command is over"
            );
            drop(sender);
        }

        #[tokio::test]
        async fn bytes_come_before_a_held_pipe_is_given_up_when_the_deadline_has_passed() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            sender.write_all(b"late").await.expect("the write");
            let mut command = draining(ExitReport::Code(0), receiver, passed());
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(b"late".to_vec())),
                "the writer holds the pipe, but what it had written is read first"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(held_open(ExitReport::Code(0))),
                "then the pipe is empty and held, and the deadline is over: the exit, marked"
            );
            drop(sender);
        }

        /// Runs `test` on a runtime whose driver has not turned, with a deadline that is over before the runtime
        /// exists. Such a deadline is past the runtime's clock at its first poll, so its timer fires on registration:
        /// the clock is over and the runtime has been told nothing about any pipe, which is what a runtime starved of
        /// its driver looks like to the step, made without a clock to wait for. The test must not yield before the
        /// step runs, or the driver turns and reports the pipe.
        fn on_a_driver_that_has_not_turned<Fut: Future<Output = ()>>(
            test: impl FnOnce(Instant) -> Fut,
        ) {
            let over = passed();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(test(over));
        }

        #[test]
        fn bytes_and_the_end_are_read_from_the_pipe_though_the_runtime_has_not_reported_them() {
            on_a_driver_that_has_not_turned(|over| async move {
                let receiver = closed_with(b"late\n");
                let mut command = draining(ExitReport::Code(0), receiver, over);
                assert_eq!(
                    next(&mut command).await,
                    Ok(Event::Output(b"late\n".to_vec())),
                    "the bytes are in the pipe: a runtime that has not reported them does not hide them from the read"
                );
                assert_eq!(
                    next(&mut command).await,
                    Ok(closed(ExitReport::Code(0))),
                    "the writer is closed: the end of the output, and not a pipe that is held"
                );
            });
        }

        #[test]
        fn bytes_are_read_before_a_held_pipe_is_given_up_though_the_runtime_has_not_reported_them()
        {
            on_a_driver_that_has_not_turned(|over| async move {
                let (receiver, writer) = held_with(b"late\n");
                let mut command = draining(ExitReport::Code(0), receiver, over);
                assert_eq!(
                    next(&mut command).await,
                    Ok(Event::Output(b"late\n".to_vec())),
                    "the deadline is over and the runtime knows of no bytes: they are in the pipe, and they are read"
                );
                assert_eq!(
                    next(&mut command).await,
                    Ok(held_open(ExitReport::Code(0))),
                    "then the pipe is empty and held, and the deadline is over: the output was cut"
                );
                drop(writer);
            });
        }

        /// Counts the wake-ups a step asks for.
        #[derive(Default)]
        struct Woken(std::sync::atomic::AtomicUsize);

        impl std::task::Wake for Woken {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }

        #[test]
        fn a_wait_on_an_empty_held_pipe_is_a_wait_and_does_not_wake_itself() {
            // A step that spins never returns, and the thread it spins on cannot be stopped. So the step runs on a
            // thread of its own and the test waits for its answer, which a spinning step never gives: the test fails
            // with a message instead of hanging, and the thread ends with the test process.
            let (answered, answer) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime");
                let waits = runtime.block_on(async {
                    let (mut sender, receiver) = pipe().expect("a pipe");
                    sender.write_all(b"x").await.expect("the write");
                    // The runtime has reported the byte: its readiness for the pipe is set, and only a read through
                    // the runtime would clear it, so the step has to.
                    receiver.readable().await.expect("the pipe is readable");
                    let mut command = draining(ExitReport::Code(0), receiver, far());
                    assert_eq!(
                        next(&mut command).await,
                        Ok(Event::Output(b"x".to_vec())),
                        "the byte is read first"
                    );
                    let asked = std::sync::Arc::new(Woken::default());
                    let waker = std::task::Waker::from(std::sync::Arc::clone(&asked));
                    let mut step = pin!(command.next_event());
                    let pending = step
                        .as_mut()
                        .poll(&mut std::task::Context::from_waker(&waker))
                        .is_pending();
                    let calls = asked.0.load(std::sync::atomic::Ordering::SeqCst);
                    drop(sender);
                    (pending, calls)
                });
                match answered.send(waits) {
                    Ok(()) | Err(_) => {}
                }
            });
            let (pending, calls) = answer.recv_timeout(Duration::from_secs(30)).expect(
                "the step returned: an empty pipe that is held is waited on, and a step that finds the runtime's readiness set again and again spins",
            );
            assert!(
                pending,
                "the pipe is empty and held, the deadline far: the step waits"
            );
            assert_eq!(
                calls, 0,
                "it waits for the runtime to report bytes and does not ask to be polled again"
            );
        }

        #[tokio::test]
        async fn a_writer_that_never_stops_is_cut_by_the_room_and_the_cut_is_reported() {
            let (mut sender, receiver) = pipe().expect("a pipe");
            // The deadline is far, so only the room can end the reading; the writer has written three reads' worth.
            sender
                .write_all(&vec![b'x'; 3 * READ_CHUNK])
                .await
                .expect("the write");
            let mut command = draining_with_room(
                ExitReport::Code(0),
                receiver,
                far(),
                Room::of(READ_CHUNK + 100),
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(vec![b'x'; READ_CHUNK])),
                "a whole read while the room lasts"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(Event::Output(vec![b'x'; 100])),
                "the read that uses the last of the room is cut to it"
            );
            assert_eq!(
                next(&mut command).await,
                Ok(held_open(ExitReport::Code(0))),
                "the writer still holds the pipe and has more: the exit says the output was cut"
            );
            assert!(
                matches!(command.phase, Phase::Delivered),
                "and no byte is read after it"
            );
            drop(sender);
        }

        #[test]
        fn a_room_is_never_empty_and_shrinks_by_what_is_read() {
            assert_eq!(
                Room::of(0),
                Room::of(1),
                "a read into no buffer reads as the end"
            );
            assert_eq!(
                Room::of(10).within(4),
                4,
                "a read fills the buffer when the room is larger"
            );
            assert_eq!(
                Room::of(3).within(8),
                3,
                "and the room when the buffer is larger"
            );
            assert_eq!(Room::of(10).after(4), Some(Room::of(6)), "what is left");
            assert_eq!(Room::of(10).after(10), None, "none left is not a room of 0");
            assert_eq!(
                Room::of(10).after(11),
                None,
                "more than the room is none left as well"
            );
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
                Ok(held_open(ExitReport::Code(0))),
                "the deadline had passed over an empty held pipe, so the reading ended with the exit, and the read end with it"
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
                matches!(
                    held.command.phase,
                    Phase::Clearing { .. } | Phase::Exited { .. }
                ),
                "the pipe was closed already, so there is nothing to drain (only any left-behind group to clear)"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(closed_leaving(ExitReport::Code(1))),
                "the exit is the report, no output is waited for, and the sleeper still in the group is named"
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
                Ok(closed_leaving(ExitReport::Code(1))),
                "then the exit, which says the sleeper in the group was ended with the command"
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
                Ok(closed_leaving(ExitReport::Code(1))),
                "and then the exit, which says the sleeper in the group was ended with the command"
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
                Ok(closed_leaving(ExitReport::Code(1))),
                "the exit, which says the sleeper in the group was ended with the command"
            );
            assert_eq!(
                next(&mut held.command).await,
                Err(ExecError::Finished),
                "and nothing after it"
            );
        }

        // `end` and the process's own exit are the same pair, and the winner is named by one look: whether the process had
        // exited when `end` looked (`try_wait`), before anything was signalled. An exit before the look is the
        // command's own (`AlreadyExited`); an exit after it is the end's (`Signalled`), however it came.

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
                Ok(closed(ExitReport::Signal(15))),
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
                Ok(closed_leaving(ExitReport::Code(1))),
                "the exit the process chose, not the terminate that came after it; the sleeper in its group is named"
            );
        }

        #[tokio::test]
        async fn an_exit_after_the_look_is_the_ends_even_when_the_process_chose_it() {
            // The process ignores terminate, so what ends it is its own input ending, after `end` looked and signalled:
            // the same order as a process that exits by itself in the moment before the signal lands.
            let mut held = Held::running("trap '' TERM; echo up >&2; read line").await;
            held.close_output();
            let outcome = {
                let mut end = pin!(held.command.end_group());
                assert!(
                    !finished_at_once(end.as_mut()).await,
                    "the look found the process running, the terminate was sent and ignored, and the end waits for the process"
                );
                drop(held.input.take());
                end.await
            };
            assert_eq!(
                outcome,
                Ok(EndOutcome::Signalled),
                "the process went after the look, so the exit is the end's, not the command's own"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(closed(ExitReport::Code(1))),
                "the exit report still holds the status the process really had: its own code, not the signal"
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
                Ok(closed(ExitReport::Code(7))),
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
            let pgid = held
                .alive()
                .process
                .group
                .pgid
                .expect("a live group holds its pgid");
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
                Ok(closed(ExitReport::Signal(15))),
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

        #[tokio::test]
        async fn a_closed_pipe_with_a_left_behind_group_clears_the_group_before_reporting_exit() {
            let mut held = Held::new().await;
            held.close_output();
            assert!(
                matches!(held.watch().await, Seen::Read(Read::Closed)),
                "the output ended before the main process exited"
            );
            held.alive().pipe.close();
            let pgid = held
                .alive()
                .process
                .group
                .pgid
                .expect("a live group holds its pgid");
            held.exited().await;
            let Seen::Reaped(status) = held.watch().await else {
                panic!("a closed pipe waits only for the process");
            };
            held.reap(status);
            assert_eq!(
                held.command.end_group().await,
                Ok(EndOutcome::AlreadyExited),
                "a command in Clearing/Exited has already reaped its leader"
            );
            assert_eq!(
                next(&mut held.command).await,
                Ok(closed_leaving(ExitReport::Code(1))),
                "the exit reports the left-behind sleeper and closed output"
            );
            assert!(
                killpg(pgid, None).is_err(),
                "once Clearing delivered the exit, no process remains in pgid {pgid}"
            );
        }
    }
}
