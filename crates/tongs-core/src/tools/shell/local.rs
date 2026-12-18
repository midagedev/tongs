use std::fs::File;

use super::executor::{ExecError, ExecRequest, Executor, RunningCommand};
#[cfg(target_os = "linux")]
use super::sandbox::Confine;
use crate::tools::seam::{BoxFuture, Millis};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalExecutor {
    grace: Millis,
}

// PIN(2026-12-09): design value, design §7.5 ("terminate, then kill after a grace period"); two seconds lets a build
// tool remove its lock files and is short beside a model turn.
const DEFAULT_GRACE: Millis = Millis::new(2_000);

impl LocalExecutor {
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

pub(super) enum Out {
    Pipe,
    Kept(File),
}

impl Executor for LocalExecutor {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        self.launched(request, Out::Pipe)
    }

    fn spawn_kept<'a>(
        &'a self,
        request: &'a ExecRequest,
        log: File,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        self.launched(request, Out::Kept(log))
    }
}

impl LocalExecutor {
    fn launched<'a>(
        &'a self,
        request: &'a ExecRequest,
        out: Out,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        #[cfg(target_os = "linux")]
        {
            Box::pin(async move { launch(request, self.grace, out).await })
        }
        #[cfg(not(target_os = "linux"))]
        {
            Box::pin(async move { start(request, self.grace, out) })
        }
    }
}

#[cfg(target_os = "linux")]
async fn launch(
    request: &ExecRequest,
    grace: Millis,
    out: Out,
) -> Result<Box<dyn RunningCommand>, ExecError> {
    if let Confine::Work(work) = &request.confine {
        let work = std::sync::Arc::clone(work);
        return confined::start_on_thread(request, grace, out, move || {
            crate::tools::shell::sandbox::restrict_this_thread(&work)
        })
        .await;
    }
    start(request, grace, out)
}

#[cfg(target_os = "linux")]
mod confined {
    use std::io;

    use tokio::runtime::Handle;
    use tokio::sync::oneshot;

    use super::{ExecError, ExecRequest, Millis, Out, RunningCommand, start};
    use crate::tools::shell::sandbox::SandboxError;

    pub(super) async fn start_on_thread(
        request: &ExecRequest,
        grace: Millis,
        out: Out,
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
        // WHY: Landlock and seccomp bind the calling thread and what it starts: this thread is made for the one command
        // and ends with it, since a pool thread would stay restricted for the file work that follows.
        let thread = std::thread::Builder::new()
            .name("tongs-confine".to_owned())
            .spawn(move || {
                // WHY: tokio registers a child with the runtime it finds, so the thread enters the caller's runtime
                // before it starts the command.
                let _inside = runtime.enter();
                let started = restrict()
                    .map_err(ExecError::Sandbox)
                    .and_then(|()| start(&request, grace, out));
                // WHY: a caller that was dropped is gone; the command comes back in the error and is dropped here,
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
fn start(
    _request: &ExecRequest,
    _grace: Millis,
    _out: Out,
) -> Result<Box<dyn RunningCommand>, ExecError> {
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

    use super::{BoxFuture, Millis, Out};
    use crate::tools::shell::executor::{
        EndOutcome, Event, ExecEnv, ExecError, ExecRequest, ExitReport, LeftBehind, OutputEnd,
        RunningCommand,
    };

    const READ_CHUNK: usize = 8 * 1024;

    // PIN(2026-12-10): design value, kept from the per-read window it replaces (PIN 2026-12-09). The group is killed at
    // the reap and the kernel closes every descriptor of a killed group within milliseconds, so what the group wrote is
    // in the pipe long before 300 ms have passed; what a writer outside the group adds after that is not the command's.
    const DRAIN_WAIT: Duration = Duration::from_millis(300);

    // PIN(2026-12-10): [d] design value: bytes already in the pipe are always read, so the budget must hold everything
    // a command that exited could have left. [r: pipe(7)] A pipe holds 16 pages by default (64 KiB on 4 KiB pages, 1 MiB
    // on 64 KiB pages) and a process may resize it up to `/proc/sys/fs/pipe-max-size`, 1 MiB by default; macOS pipes
    // hold at most 64 KiB. So 1 MiB is the largest pipe an unprivileged command can have left full, and past it the
    // writer is not a command that exited but a process outside the group that keeps writing, which the exit then
    // reports ([`OutputEnd::HeldOpen`]).
    const DRAIN_ROOM: Room = Room::of(1 << 20);

    const POLL: Duration = Duration::from_millis(10);

    // PIN(2026-12-18): design value. SIGKILL ends every member but one in uninterruptible sleep within milliseconds; a
    // stop that waits on such a member past this is left to the group's drop, so a stop or a session's end finishes.
    const KILL_WAIT: Duration = Duration::from_secs(2);

    // PIN(2026-12-18): design value. A pipeline's member that the closed pipe ends exits within milliseconds of the
    // shell; one still there after this wait is a process the command left running on purpose, kept as a job.
    const SETTLE: Duration = Duration::from_millis(50);

    // PIN(2026-12-18): design value. How often a kept group is looked at for its end: a job's end is told at the next
    // request, which is seconds away, and a look is one system call.
    const KEPT_POLL: Duration = Duration::from_millis(250);

    // PIN(2026-12-18): design value. What the call itself shows of a kept group's output before it returns: the lines
    // a server prints as it starts; a group that writes on without a pause has the rest in its job's log.
    const KEPT_ROOM: usize = 64 * 1024;

    pub(super) fn start(
        request: &ExecRequest,
        grace: Millis,
        out: Out,
    ) -> Result<Box<dyn RunningCommand>, ExecError> {
        if request.argv.is_empty() {
            return Err(ExecError::EmptyCommand);
        }
        let (shown, script) = out_of_argv(&request.argv);
        let argv = request
            .confine
            .command_line(&shown)
            .map_err(ExecError::Sandbox)?;
        let (program, arguments) = argv.split_first().ok_or(ExecError::EmptyCommand)?;
        let io = |op| {
            move |error: io::Error| ExecError::Io {
                op,
                kind: error.kind(),
            }
        };
        let (for_stdout, pipe, kept): (OwnedFd, _, _) = match out {
            Out::Pipe => {
                let (sender, receiver) = pipe().map_err(io("create the output pipe"))?;
                let sender = sender
                    .into_blocking_fd()
                    .map_err(io("open the output pipe"))?;
                (sender, Pipe::Open(receiver), false)
            }
            Out::Kept(log) => (log.into(), Pipe::Closed, true),
        };
        let for_stderr = for_stdout
            .try_clone()
            .map_err(io("share the output pipe"))?;
        // WHY: the block ends `command`, which holds the pipe's write ends; dropping it here is what lets the reader see
        // the end of the output.
        let child = {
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
            if let Some(script) = script {
                command.env(SCRIPT_VAR, script);
            }
            command
                .stdin(Stdio::null())
                .stdout(Stdio::from(for_stdout))
                .stderr(Stdio::from(for_stderr))
                .process_group(0)
                .kill_on_drop(!kept);
            command.spawn().map_err(|error| ExecError::Spawn {
                program: program.clone(),
                kind: error.kind(),
            })?
        };
        // WHY: a kept job outlives tongs, so tongs never signals its group, not at its exit nor when it is dropped.
        let process = if kept {
            Process {
                child,
                group: Group { pgid: None },
            }
        } else {
            Process::of(child)?
        };
        Ok(Box::new(Running {
            phase: Phase::Alive(Alive { process, pipe }),
            grace: Duration::from_millis(grace.get()),
            drain: DRAIN_WAIT,
            room: DRAIN_ROOM,
            keep: false,
        }))
    }

    const SCRIPT_VAR: &str = "TONGS_COMMAND";

    // WHY: a script in the argv of tongs's own `sh` is matched by a `pkill -f` the script runs, which then ends the call.
    const FROM_ENV: &str = "eval \"unset TONGS_COMMAND;$TONGS_COMMAND\"";

    // WHY: bash-as-sh runs a lone outside command in its own place, so a signal that ends it is the call's; through eval
    // it would be sh's exit 128+N and a line of its own. Only a word exec reaches the same program as sh would is exec'd.
    const FROM_ENV_EXEC: &str = "eval \"unset TONGS_COMMAND;exec $TONGS_COMMAND\"";

    fn out_of_argv(argv: &[String]) -> (std::borrow::Cow<'_, [String]>, Option<&str>) {
        match argv {
            [sh, flag, script] if sh == "/bin/sh" && flag == "-c" => {
                let run = if lone_command(script) {
                    FROM_ENV_EXEC
                } else {
                    FROM_ENV
                };
                (
                    std::borrow::Cow::Owned(vec![sh.clone(), flag.clone(), run.to_owned()]),
                    Some(script.as_str()),
                )
            }
            _ => (std::borrow::Cow::Borrowed(argv), None),
        }
    }

    const NOT_PROGRAMS: &[&str] = &[
        "!",
        ".",
        ":",
        "[",
        "[[",
        "]]",
        "alias",
        "bg",
        "bind",
        "break",
        "builtin",
        "caller",
        "case",
        "cd",
        "command",
        "compgen",
        "complete",
        "continue",
        "coproc",
        "declare",
        "dirs",
        "disown",
        "do",
        "done",
        "echo",
        "elif",
        "else",
        "enable",
        "esac",
        "eval",
        "exec",
        "exit",
        "export",
        "false",
        "fc",
        "fg",
        "fi",
        "for",
        "function",
        "getopts",
        "hash",
        "help",
        "history",
        "if",
        "in",
        "jobs",
        "kill",
        "let",
        "local",
        "logout",
        "mapfile",
        "popd",
        "printf",
        "pushd",
        "pwd",
        "read",
        "readarray",
        "readonly",
        "return",
        "select",
        "set",
        "shift",
        "shopt",
        "source",
        "suspend",
        "test",
        "then",
        "time",
        "times",
        "trap",
        "true",
        "type",
        "typeset",
        "ulimit",
        "umask",
        "unalias",
        "unset",
        "until",
        "wait",
        "while",
        "{",
        "}",
    ];

    fn lone_command(script: &str) -> bool {
        let bytes = script.as_bytes();
        let operator = bytes.iter().enumerate().any(|(at, byte)| match byte {
            b';' | b'|' | b'\n' | b'(' | b')' | b'{' | b'}' | b'`' => true,
            b'&' => !matches!(
                at.checked_sub(1).and_then(|before| bytes.get(before)),
                Some(b'>' | b'<')
            ),
            _ => false,
        });
        let first = script.split_whitespace().next().unwrap_or_default();
        let plain = !first.is_empty()
            && first.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'_' | b'.' | b'/' | b'+' | b'-' | b':' | b'@' | b'%' | b','
                    )
            });
        !operator && plain && !NOT_PROGRAMS.contains(&first)
    }

    // WHY: a group is signalled by number, so a number freed by an empty group may name a stranger's: accepted, see
    // docs/design.md "Accepted risk, a group id that names another group".
    struct Group {
        pgid: Option<Pid>,
    }

    impl Group {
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

        fn signal(&self, signal: Option<Signal>) -> Result<bool, ExecError> {
            let Some(pgid) = self.pgid else {
                return Ok(false);
            };
            match killpg(pgid, signal) {
                Ok(()) => Ok(true),
                // WHY: EPERM reads as "no group": it is macOS's answer for a group of zombies. It is wrong for a member
                // that changed its real user id (a program run through `sudo`), which only root can signal.
                Err(Errno::ESRCH | Errno::EPERM) => Ok(false),
                Err(errno) => Err(ExecError::Io {
                    op: "signal the process group",
                    kind: io::Error::from(errno).kind(),
                }),
            }
        }

        fn has_a_live_member(&self) -> Result<bool, ExecError> {
            Ok(self.signal(None)? && !self.pgid.is_some_and(only_zombies))
        }

        fn kill_once(&mut self) -> Result<bool, ExecError> {
            let alive = self.signal(Some(Signal::SIGKILL))?;
            if !alive {
                self.pgid = None;
            }
            Ok(alive)
        }

        fn take(&mut self) -> Option<Self> {
            self.pgid.take().map(|pgid| Self { pgid: Some(pgid) })
        }

        async fn terminate(&mut self, grace: Duration) -> Result<(), ExecError> {
            self.signal(Some(Signal::SIGTERM))?;
            let deadline = Instant::now() + grace;
            while Instant::now() < deadline && self.has_a_live_member()? {
                sleep(POLL).await;
            }
            let deadline = Instant::now() + KILL_WAIT;
            while self.has_a_live_member()? {
                if Instant::now() >= deadline {
                    return Ok(());
                }
                self.signal(Some(Signal::SIGKILL))?;
                sleep(POLL).await;
            }
            self.pgid = None;
            Ok(())
        }
    }

    impl Drop for Group {
        fn drop(&mut self) {
            if let Some(pgid) = self.pgid.take() {
                // WHY: nobody can handle a failure here and the group is what is being removed: a failed kill means it is
                // already gone.
                killpg(pgid, Signal::SIGKILL).ok();
            }
        }
    }

    // WHY: Linux keeps an exited member in its group until it is reaped, and an orphan under a PID 1 that never reaps
    // (a container's `sleep infinity`) stays a zombie there for good: `tar xzf f | head` leaves tar's gzip so.
    #[cfg(target_os = "linux")]
    fn only_zombies(pgid: Pid) -> bool {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        !entries.filter_map(Result::ok).any(|entry| {
            std::fs::read_to_string(entry.path().join("stat"))
                .is_ok_and(|stat| live_member(&stat, pgid.as_raw()))
        })
    }

    #[cfg(not(target_os = "linux"))]
    const fn only_zombies(_pgid: Pid) -> bool {
        false
    }

    #[cfg(any(target_os = "linux", test))]
    fn live_member(stat: &str, pgid: i32) -> bool {
        let Some((_, fields)) = stat.rsplit_once(") ") else {
            return false;
        };
        let mut fields = fields.split(' ');
        let state = fields.next();
        let group = fields.nth(1).and_then(|group| group.parse::<i32>().ok());
        group == Some(pgid) && !matches!(state, Some("Z" | "X"))
    }

    fn group_id(pid: u32) -> Option<Pid> {
        i32::try_from(pid)
            .ok()
            .filter(|pid| *pid > 1)
            .map(Pid::from_raw)
    }

    struct Process {
        child: Child,
        group: Group,
    }

    impl Process {
        fn of(child: Child) -> Result<Self, ExecError> {
            let group = Group::of(&child)?;
            Ok(Self { child, group })
        }

        fn exit_so_far(&mut self) -> Result<Option<ExitReport>, ExecError> {
            self.child.try_wait().transpose().map(exit_of).transpose()
        }

        async fn terminate(&mut self, grace: Duration) -> Result<ExitReport, ExecError> {
            self.group.signal(Some(Signal::SIGTERM))?;
            let deadline = Instant::now() + grace;
            if let Ok(status) = timeout(grace, self.child.wait()).await {
                let exit = exit_of(status)?;
                while Instant::now() < deadline && self.group.has_a_live_member()? {
                    sleep(POLL).await;
                }
                Ok(exit)
            } else {
                self.group.signal(Some(Signal::SIGKILL))?;
                // WHY: no bound on this wait: SIGKILL ends every process but one in uninterruptible sleep, and a timeout
                // would report an error for a process that is still there.
                exit_of(self.child.wait().await)
            }
        }
    }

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

    enum Pipe {
        Open(Receiver),
        Closed,
    }

    impl Pipe {
        // WHY: dropping the read end ends the output for the writers; on macOS a child forked between the pipe and its
        // close-on-exec keeps a read end that nothing here can close, so a command's end does not wait for that writer.
        fn close(&mut self) {
            *self = Self::Closed;
        }

        fn hand_over(&mut self) -> Self {
            mem::replace(self, Self::Closed)
        }
    }

    enum Phase {
        Alive(Alive),
        Draining(Draining),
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
        Settling(Kept),
        Kept(Kept),
        Delivered,
    }

    struct Kept {
        exit: ExitReport,
        reader: Option<Receiver>,
        group: Group,
        told: bool,
        room: usize,
        looked: Option<Instant>,
    }

    struct Alive {
        process: Process,
        pipe: Pipe,
    }

    struct Draining {
        exit: ExitReport,
        left: LeftBehind,
        reader: Receiver,
        group: Option<Group>,
        until: Instant,
        room: Room,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Room(usize);

    impl Room {
        const fn of(bytes: usize) -> Self {
            Self(if bytes == 0 { 1 } else { bytes })
        }

        fn within(self, len: usize) -> usize {
            self.0.min(len)
        }

        fn after(self, count: usize) -> Option<Self> {
            self.0.checked_sub(count).filter(|left| *left > 0).map(Self)
        }
    }

    enum Read {
        Bytes(usize),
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

    enum Seen {
        Read(Read),
        Reaped(io::Result<ExitStatus>),
    }

    enum Drained {
        Read(Read),
        Spent(usize),
        Expired,
    }

    enum More {
        Readable,
        Poll,
        Failed(io::ErrorKind),
        Deadline,
    }

    impl Alive {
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

        fn reaped(
            &mut self,
            exit: ExitReport,
            until: Instant,
            room: Room,
            keep: bool,
        ) -> Result<Phase, ExecError> {
            let left = if self.process.group.has_a_live_member()? {
                LeftBehind::Running
            } else {
                LeftBehind::Nothing
            };
            if keep && left == LeftBehind::Running {
                let reader = match self.pipe.hand_over() {
                    Pipe::Open(reader) => Some(reader),
                    Pipe::Closed => None,
                };
                return Ok(Phase::Settling(Kept {
                    exit,
                    reader,
                    group: Group {
                        pgid: self.process.group.pgid.take(),
                    },
                    told: false,
                    room: KEPT_ROOM,
                    looked: None,
                }));
            }
            // WHY: the group stays armed after the first SIGKILL and is re-killed on POLL until ESRCH/EPERM disarms it:
            // on macOS a grandchild mid-fork in a background subshell can join the group just after one signal.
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

    // WHY: a read through the runtime (`Receiver::try_read`) answers WouldBlock from its cached readiness, without a
    // system call, until its driver has run: it can call a pipe empty that holds bytes or is closed. This asks the kernel.
    fn read_now(reader: &Receiver, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match nix::unistd::read(reader, buffer) {
                Err(Errno::EINTR) => {}
                result => return result.map_err(io::Error::from),
            }
        }
    }

    impl Kept {
        // WHY: on Linux a look at the members reads all of /proc; a group that writes in bursts would have it done after
        // each one, so only the cheap signal is sent every time and the members are read once a KEPT_POLL.
        fn ended(&mut self) -> Result<bool, ExecError> {
            if !self.group.signal(None)? {
                return Ok(true);
            }
            if self.looked.is_some_and(|at| at.elapsed() < KEPT_POLL) {
                return Ok(false);
            }
            self.looked = Some(Instant::now());
            Ok(!self.group.has_a_live_member()?)
        }

        async fn next(&mut self, chunk: &mut [u8]) -> Result<Option<Event>, ExecError> {
            loop {
                if let Some(reader) = self.reader.as_ref().filter(|_| self.told || self.room > 0) {
                    match read_now(reader, chunk) {
                        Ok(0) => self.reader = None,
                        Ok(count) => {
                            self.room = self.room.saturating_sub(count);
                            return output(chunk, count).map(Some);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                        Err(error) => return Err(unreadable(error.kind())),
                    }
                }
                if !self.told {
                    self.told = true;
                    return Ok(Some(Event::Exited {
                        exit: self.exit,
                        output: OutputEnd::Closed,
                        left: LeftBehind::Running,
                    }));
                }
                if self.ended()? {
                    self.group.pgid = None;
                    return Ok(None);
                }
                match &self.reader {
                    Some(reader) => {
                        let readable = reader.readable();
                        // WHY: the tick bounds the wait, so a group that ended with its output held open elsewhere is seen.
                        if timeout(KEPT_POLL, readable).await.is_ok() {
                            reader
                                .try_io(|| Err::<(), io::Error>(io::ErrorKind::WouldBlock.into()))
                                .ok();
                        }
                    }
                    None => sleep(KEPT_POLL).await,
                }
            }
        }
    }

    impl Draining {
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

        // WHY: cleared before the look: a cache that stays set would wake every wait at once; bytes that arrive after it
        // raise it again, and bytes from before it are seen by the look.
        fn forget_readiness(&self) {
            match self
                .reader
                .try_io(|| Err::<(), io::Error>(io::ErrorKind::WouldBlock.into()))
            {
                Ok(()) | Err(_) => {}
            }
        }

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

    struct Running {
        phase: Phase,
        grace: Duration,
        drain: Duration,
        room: Room,
        keep: bool,
    }

    fn unreadable(kind: io::ErrorKind) -> ExecError {
        ExecError::Io {
            op: "read the output",
            kind,
        }
    }

    fn output(chunk: &[u8], count: usize) -> Result<Event, ExecError> {
        chunk
            .get(..count)
            .map(|bytes| Event::Output(bytes.to_vec()))
            .ok_or_else(|| unreadable(io::ErrorKind::InvalidData))
    }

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
                            self.phase = alive.reaped(
                                exit_of(status)?,
                                until(self.drain),
                                self.room,
                                self.keep,
                            )?;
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
                    Phase::Settling(_) => {
                        sleep(SETTLE).await;
                        let Phase::Settling(mut kept) =
                            mem::replace(&mut self.phase, Phase::Delivered)
                        else {
                            continue;
                        };
                        self.phase = if kept.group.has_a_live_member()? {
                            Phase::Kept(kept)
                        } else {
                            kept.group.pgid = None;
                            match kept.reader {
                                Some(reader) => Phase::Draining(Draining {
                                    exit: kept.exit,
                                    left: LeftBehind::Nothing,
                                    reader,
                                    group: None,
                                    until: until(self.drain),
                                    room: self.room,
                                }),
                                None => Phase::Exited {
                                    exit: kept.exit,
                                    output: OutputEnd::Closed,
                                    left: LeftBehind::Nothing,
                                },
                            }
                        };
                    }
                    Phase::Kept(kept) => {
                        if let Some(event) = kept.next(&mut chunk).await? {
                            return Ok(event);
                        }
                        self.phase = Phase::Exited {
                            exit: kept.exit,
                            output: OutputEnd::Closed,
                            left: LeftBehind::Nothing,
                        };
                    }
                    Phase::Delivered => return Err(ExecError::Finished),
                }
            }
        }

        async fn end_group(&mut self) -> Result<EndOutcome, ExecError> {
            match &mut self.phase {
                Phase::Alive(alive) => {
                    if let Some(exit) = alive.process.exit_so_far()? {
                        self.phase = alive.reaped(exit, until(self.drain), self.room, false)?;
                        return Ok(EndOutcome::AlreadyExited);
                    }
                    let exit = alive.process.terminate(self.grace).await?;
                    self.phase = alive.reaped(exit, until(self.drain), self.room, false)?;
                    Ok(EndOutcome::Signalled)
                }
                Phase::Settling(kept) | Phase::Kept(kept) => {
                    kept.group.terminate(self.grace).await?;
                    Ok(EndOutcome::Signalled)
                }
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

        fn keep_left(&mut self) {
            self.keep = true;
        }

        fn group(&self) -> Option<u32> {
            match &self.phase {
                Phase::Alive(alive) => alive.process.child.id(),
                Phase::Settling(kept) | Phase::Kept(kept) => kept
                    .group
                    .pgid
                    .and_then(|pgid| u32::try_from(pgid.as_raw()).ok()),
                Phase::Draining(_)
                | Phase::Clearing { .. }
                | Phase::Exited { .. }
                | Phase::Delivered => None,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use std::future::ready;

        use tokio::io::AsyncWriteExt;
        use tokio::net::unix::pipe::Sender;
        use tokio::process::ChildStdin;

        use super::*;

        async fn next(command: &mut Running) -> Result<Event, ExecError> {
            tokio::time::timeout(Duration::from_secs(30), command.next_event())
                .await
                .expect("the next event came within 30 s")
        }

        fn closed(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::Closed,
                left: LeftBehind::Nothing,
            }
        }

        fn closed_leaving(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::Closed,
                left: LeftBehind::Running,
            }
        }

        fn held_open(exit: ExitReport) -> Event {
            Event::Exited {
                exit,
                output: OutputEnd::HeldOpen,
                left: LeftBehind::Nothing,
            }
        }

        async fn finished_at_once<F: Future + ?Sized>(future: std::pin::Pin<&mut F>) -> bool {
            tokio::select! {
                biased;
                _ = future => true,
                () = ready(()) => false,
            }
        }

        static FORKS: std::sync::Mutex<()> = std::sync::Mutex::new(());

        fn forks() -> std::sync::MutexGuard<'static, ()> {
            FORKS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn closed_with(bytes: &[u8]) -> Receiver {
            let reader = {
                let _forks = forks();
                let (reader, mut writer) = std::io::pipe().expect("a pipe");
                std::io::Write::write_all(&mut writer, bytes).expect("the write");
                reader
            };
            Receiver::from_owned_fd(OwnedFd::from(reader)).expect("a read end")
        }

        fn held_with(bytes: &[u8]) -> (Receiver, std::io::PipeWriter) {
            let (reader, mut writer) = std::io::pipe().expect("a pipe");
            std::io::Write::write_all(&mut writer, bytes).expect("the write");
            let receiver = Receiver::from_owned_fd(OwnedFd::from(reader)).expect("a read end");
            (receiver, writer)
        }

        fn far() -> Instant {
            Instant::now() + Duration::from_secs(3600)
        }

        fn passed() -> Instant {
            Instant::now()
        }

        struct Held {
            command: Running,
            writer: Option<Sender>,
            input: Option<ChildStdin>,
        }

        impl Held {
            async fn new() -> Self {
                Self::running("sleep 300 & echo up >&2; read line").await
            }

            async fn running(script: &str) -> Self {
                let (writer, reader) = pipe().expect("a pipe");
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
                        keep: false,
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
                    | Phase::Settling(_)
                    | Phase::Kept(_)
                    | Phase::Delivered => {
                        panic!("the command is no longer alive")
                    }
                }
            }

            async fn write(&mut self, bytes: &[u8]) {
                let writer = self.writer.as_mut().expect("the output is still open");
                writer
                    .write_all(bytes)
                    .await
                    .expect("the pipe takes the bytes");
            }

            fn close_output(&mut self) {
                drop(self.writer.take());
            }

            fn let_it_exit(&mut self) {
                drop(self.input.take());
            }

            async fn exited(&mut self) {
                self.let_it_exit();
                self.alive()
                    .process
                    .child
                    .wait()
                    .await
                    .expect("sh was waited for");
            }

            async fn watch(&mut self) -> Seen {
                let mut chunk = vec![0_u8; READ_CHUNK];
                tokio::time::timeout(Duration::from_secs(30), self.alive().watch(&mut chunk))
                    .await
                    .expect("the command showed something within 30 s")
            }

            async fn shows_nothing_yet(&mut self) -> bool {
                let mut chunk = vec![0_u8; READ_CHUNK];
                let alive = self.alive();
                tokio::select! {
                    biased;
                    _ = alive.watch(&mut chunk) => false,
                    () = ready(()) => true,
                }
            }

            fn reap(&mut self, status: io::Result<ExitStatus>) {
                let exit = exit_of(status).expect("a status that is a code or a signal");
                let until = until(self.command.drain);
                let room = self.command.room;
                let alive = self.alive();
                self.command.phase = alive
                    .reaped(exit, until, room, false)
                    .expect("one look at the group cannot fail here");
            }
        }

        fn draining(exit: ExitReport, reader: Receiver, until: Instant) -> Running {
            draining_with_room(exit, reader, until, DRAIN_ROOM)
        }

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
                keep: false,
            }
        }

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
                keep: false,
            }
        }

        #[test]
        fn a_member_of_the_group_is_live_unless_it_is_a_zombie() {
            let line = |state: &str, group: i32| format!("42 (a (b) c) {state} 1 {group} 42 0 -1");
            assert!(live_member(&line("S", 7), 7), "a sleeping member is live");
            assert!(live_member(&line("R", 7), 7), "a running member is live");
            assert!(!live_member(&line("Z", 7), 7), "a zombie has exited");
            assert!(!live_member(&line("X", 7), 7), "a dead task has exited");
            assert!(
                !live_member(&line("S", 8), 7),
                "a process of another group is not a member"
            );
            assert!(
                !live_member("garbage", 7),
                "a line that does not parse names no member"
            );
        }

        #[test]
        fn only_a_lone_outside_command_is_execd_in_the_place_of_sh() {
            for script in [
                "python3 train.py --epochs 3",
                "npm run dev > out.log 2>&1",
                "./server --port=8080",
                "pkill -f server.py",
                "cargo test 'a b' \"c\" $HOME",
            ] {
                assert!(lone_command(script), "{script:?} is one outside command");
            }
            for script in [
                "make; make test",
                "make && make test",
                "make || true",
                "ls | wc -l",
                "npm run dev &",
                "make\nmake test",
                "echo $(date)",
                "echo `date`",
                "{ make; }",
                "(make)",
                "echo hi",
                "cd sub",
                "exit 3",
                "FOO=1 make",
                "$CMD run",
                "'make' x",
                "time make",
                "! make",
                "",
                "   ",
            ] {
                assert!(!lone_command(script), "{script:?} is not exec'd");
            }
        }

        #[tokio::test]
        async fn a_group_of_only_zombies_is_terminated_at_once() {
            let mut child = {
                use std::os::unix::process::CommandExt as _;
                let _forks = forks();
                std::process::Command::new("/bin/sh")
                    .args(["-c", "exec sleep 300"])
                    .stdin(Stdio::null())
                    .process_group(0)
                    .spawn()
                    .expect("sh starts")
            };
            let pgid = group_id(child.id()).expect("a group id");
            killpg(pgid, Signal::SIGKILL).expect("the kill");
            let mut group = Group { pgid: Some(pgid) };
            let ended = timeout(
                Duration::from_secs(5),
                group.terminate(Duration::from_millis(100)),
            )
            .await;
            child.wait().expect("the zombie is reaped");
            assert!(
                matches!(ended, Ok(Ok(()))),
                "a group whose members are all zombies is gone: {ended:?}"
            );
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

        #[derive(Default)]
        struct Woken(std::sync::atomic::AtomicUsize);

        impl std::task::Wake for Woken {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }

        #[test]
        fn a_wait_on_an_empty_held_pipe_is_a_wait_and_does_not_wake_itself() {
            let (answered, answer) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime");
                let waits = runtime.block_on(async {
                    let (mut sender, receiver) = pipe().expect("a pipe");
                    sender.write_all(b"x").await.expect("the write");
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
            drop(command);
            let gone = async {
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
