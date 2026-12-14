//! The pipe to a Chromium-family browser: `--remote-debugging-pipe` reads the protocol's commands from descriptor 3 and
//! writes its answers and events to descriptor 4, each message one JSON object ended by a NUL byte.
//!
//! std cannot hand a child descriptors other than 0, 1 and 2 without `unsafe` (R1), so the browser is started by `sh`,
//! which moves them before it becomes the browser: `exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2`. The command's standard
//! input is the pipe the commands go down, its standard output the one the answers come up, and the browser starts with
//! both moved to 3 and 4 and its own standard input and output on `/dev/null` and the error pipe. `exec` keeps the
//! process: the child tongs started, its process group and the browser are one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
#[cfg(unix)]
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, ChildStdin, ChildStdout};
#[cfg(unix)]
use tokio::process::{ChildStderr, Command};
use tokio::task::JoinHandle;
use tokio::time::{Duration, Instant, sleep_until, timeout, timeout_at};

use super::PageError;
use super::cpus::Cpus;
use crate::tools::Confine;

/// The line `sh` runs: the browser, with the two pipes moved to the descriptors the protocol uses.
#[cfg(unix)]
pub(super) const REMAP: &str = r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2"#;

/// The most bytes one message may hold: a screenshot of the largest viewport is far under it.
// PIN(2026-12-12): design value: a 1280×800 png screenshot is about 0.3 MB [m: the round's probe], 0.4 MB in base64; 32 MiB
// holds a hundred times that, and a browser that sends more is not answering the protocol.
const MESSAGE_MAX: usize = 32 << 20;

/// One read from the pipe.
const READ_CHUNK: usize = 64 * 1024;

/// The most bytes of the browser's standard error kept from its end, for the error of a browser that did not start.
#[cfg(unix)]
const STDERR_KEPT: usize = 2048;

/// The bytes of the browser's standard error kept from its start: where a browser that ends at start says why (its
/// fatal line comes before the crash dump that fills the end).
// PIN(2026-12-13): design value; a fatal line with its explanation is about 900 bytes [m: "No usable sandbox!" from a
// Chromium run as a user on a machine that restricts user namespaces].
#[cfg(unix)]
const STDERR_HEAD: usize = 2048;

/// How long the pipe is read after the browser ended, for what it wrote before it did.
// PIN(2026-12-13): design value: the bytes are in the pipe already; a helper process the browser started may keep the
// pipe open, so its end is not waited for.
const AFTER_EXIT: Duration = Duration::from_millis(100);

/// How long the reader of the browser's standard error is given after the browser's group was killed, to read what is
/// in the pipe; what it kept by then is the browser's words.
// PIN(2026-12-13): design value: the bytes are in the pipe already and read in microseconds; a process that left the
// group (a crash handler, a helper that started its own) may keep the pipe open, so its end is not waited for. 1 s, not
// the 100 ms of `AFTER_EXIT`: [d] a process held to a share of a core runs in slices of a period (100 ms by default,
// 1 s in the round's slow-machine runs), so a reader can wait most of one period for its turn.
const AFTER_KILL: Duration = Duration::from_secs(1);

/// A message from the browser: the answer to a command (it has an `id`), or an event.
#[derive(Debug, Deserialize)]
pub(super) struct Incoming {
    /// The command it answers.
    pub(super) id: Option<u64>,
    /// The event's name.
    pub(super) method: Option<String>,
    /// The session (target) it belongs to.
    #[serde(rename = "sessionId")]
    pub(super) session: Option<String>,
    /// The answer.
    pub(super) result: Option<Value>,
    /// The refusal of a command.
    pub(super) error: Option<Value>,
    /// The event's parameters.
    pub(super) params: Option<Value>,
}

/// How waiting for a message ended without one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Quiet {
    /// The deadline came first.
    Deadline,
    /// The browser closed its end.
    Closed,
    /// The browser's process ended, as its status says (a helper it started may still hold the pipe open).
    Exited(String),
}

/// The browser as a process: the child, its pipes, and the group it leads.
pub(super) struct Wire {
    child: Child,
    #[cfg(unix)]
    group: Group,
    input: ChildStdin,
    output: ChildStdout,
    buffer: Vec<u8>,
    next: u64,
    stderr: Stderr,
    /// How the browser's process ended, once it has, and whether the pipe was read after it.
    exited: Option<(ExitStatus, bool)>,
    /// What the browser was held to when it was started.
    cpus: Cpus,
}

/// What a browser is started with.
pub(super) struct Start<'a> {
    /// The program.
    pub(super) program: &'a Path,
    /// Its arguments.
    pub(super) arguments: Vec<String>,
    /// The environment it gets, the child's own cleared first.
    pub(super) env: Vec<(String, String)>,
    /// Where it may write: nothing held, or the session's sandbox (Linux only; see [`spawn`]).
    pub(super) confine: &'a Confine,
    /// The folder it starts in.
    pub(super) cwd: PathBuf,
    /// The most CPUs it may run on, and where in the list of the CPUs the process may use the row of them starts (Linux;
    /// elsewhere the browser is not held).
    pub(super) cpus: (usize, usize),
}

impl Wire {
    /// Starts the browser of `start`.
    ///
    /// # Errors
    ///
    /// [`PageError::Start`] when it cannot be started.
    #[cfg(unix)]
    pub(super) async fn start(start: Start<'_>) -> Result<Self, PageError> {
        let mut command = Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(REMAP)
            .arg(start.program)
            .args(&start.arguments)
            .current_dir(&start.cwd)
            .env_clear()
            .envs(
                start
                    .env
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        let (mut child, cpus) = spawn(command, start.confine, start.cpus).await?;
        let group = Group::of(&child)?;
        let missing = || PageError::Start {
            detail: "the browser's pipes were not made".to_owned(),
        };
        let input = child.stdin.take().ok_or_else(missing)?;
        let output = child.stdout.take().ok_or_else(missing)?;
        let stderr = Stderr::read(child.stderr.take().ok_or_else(missing)?);
        Ok(Self {
            child,
            group,
            input,
            output,
            buffer: Vec::new(),
            next: 0,
            stderr,
            exited: None,
            cpus,
        })
    }

    /// Starts the browser of `start` (non-Unix platforms do not support `/bin/sh` descriptor 3/4 remapping).
    ///
    /// # Errors
    ///
    /// Always returns [`PageError::Start`] naming the platform limitation.
    #[cfg(not(unix))]
    pub(super) async fn start(start: Start<'_>) -> Result<Self, PageError> {
        let Start {
            program,
            arguments,
            env,
            confine,
            cwd,
            cpus,
        } = start;
        let _ = (arguments, env, confine, cwd, cpus);
        std::future::ready(Err(PageError::Start {
            detail: format!(
                "{}: the headless browser pipe transport requires Unix descriptor remapping",
                program.display()
            ),
        }))
        .await
    }

    /// What the browser was held to when it was started.
    pub(super) const fn cpus(&self) -> Cpus {
        self.cpus
    }

    /// Sends a command and returns its id. `session` names the target it is for; `None` is the browser.
    ///
    /// # Errors
    ///
    /// [`PageError::Pipe`] when the browser's end is closed.
    pub(super) async fn send(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<u64, PageError> {
        self.next = self.next.saturating_add(1);
        let id = self.next;
        let mut message = json!({"id": id, "method": method, "params": params});
        if let (Some(session), Some(object)) = (session, message.as_object_mut()) {
            object.insert("sessionId".to_owned(), Value::String(session.to_owned()));
        }
        let mut bytes = serde_json::to_vec(&message).map_err(|error| PageError::Pipe {
            detail: error.to_string(),
        })?;
        bytes.push(0);
        self.input
            .write_all(&bytes)
            .await
            .map_err(|error| PageError::Pipe {
                detail: format!("write {method}: {error}"),
            })?;
        Ok(id)
    }

    /// The next message, or why none came before `deadline`.
    ///
    /// # Errors
    ///
    /// [`PageError::Pipe`] for a message that is not JSON or is larger than [`MESSAGE_MAX`], or a read that failed.
    ///
    /// # Cancel safety
    ///
    /// Dropped, no byte is lost: what was read stays in the buffer for the next call.
    pub(super) async fn next(
        &mut self,
        deadline: Instant,
    ) -> Result<Result<Incoming, Quiet>, PageError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == 0) {
                let message: Vec<u8> = self.buffer.drain(..=end).collect();
                let body = message.get(..end).unwrap_or_default();
                let incoming = serde_json::from_slice(body).map_err(|error| PageError::Pipe {
                    detail: format!("a message that is not the protocol's: {error}"),
                })?;
                return Ok(Ok(incoming));
            }
            if self.buffer.len() > MESSAGE_MAX {
                return Err(PageError::Pipe {
                    detail: format!("a message over {MESSAGE_MAX} bytes"),
                });
            }
            let mut chunk = vec![0_u8; READ_CHUNK];
            // The browser is gone: what it wrote before is read once, briefly, and then the wait ends at once rather
            // than at the deadline.
            let read = if let Some((status, drained)) = self.exited {
                if drained {
                    return Ok(Err(Quiet::Exited(status.to_string())));
                }
                self.exited = Some((status, true));
                let Ok(read) = timeout(AFTER_EXIT, self.output.read(&mut chunk)).await else {
                    return Ok(Err(Quiet::Exited(status.to_string())));
                };
                read
            } else {
                tokio::select! {
                    biased;
                    read = self.output.read(&mut chunk) => read,
                    status = self.child.wait() => {
                        let status = status.map_err(|error| PageError::Pipe {
                            detail: format!("wait: {error}"),
                        })?;
                        self.exited = Some((status, false));
                        continue;
                    }
                    () = sleep_until(deadline) => return Ok(Err(Quiet::Deadline)),
                }
            };
            match read {
                Ok(0) => {
                    return Ok(Err(self.exited.map_or(Quiet::Closed, |(status, _)| {
                        Quiet::Exited(status.to_string())
                    })));
                }
                Ok(read) => self
                    .buffer
                    .extend_from_slice(chunk.get(..read).unwrap_or_default()),
                Err(error) => {
                    return Err(PageError::Pipe {
                        detail: format!("read: {error}"),
                    });
                }
            }
        }
    }

    /// How the browser's process ended, once it has been seen to end.
    pub(super) fn exited(&self) -> Option<String> {
        self.exited.map(|(status, _)| status.to_string())
    }

    /// Ends the browser: asks it to close, waits for it until `deadline`, then kills its whole group whatever it did,
    /// and returns what it wrote to its standard error.
    pub(super) async fn end(mut self, deadline: Instant) -> Vec<u8> {
        // A browser that is already gone cannot be asked; the kill below ends what is left either way.
        if self.send("Browser.close", json!({}), None).await.is_ok() {
            // R4 reason: the wait is bounded and the group is killed after it whatever it answered.
            timeout_at(deadline, self.child.wait()).await.ok();
        }
        #[cfg(unix)]
        self.group.kill();
        #[cfg(not(unix))]
        self.child.start_kill().ok();
        // The child is reaped here; the kill above ended it.
        self.child.wait().await.ok();
        self.stderr.written(AFTER_KILL).await
    }

    /// Kills the whole group now and returns what the browser had written to its standard error by then: for a browser
    /// that did not answer, or ended.
    pub(super) async fn kill(mut self) -> Vec<u8> {
        #[cfg(unix)]
        self.group.kill();
        #[cfg(not(unix))]
        self.child.start_kill().ok();
        self.child.wait().await.ok();
        self.stderr.written(AFTER_KILL).await
    }
}

/// The browser's standard error, read as it comes so a full pipe never stops the browser: what was read is kept where
/// it can be taken at any moment, not only at the pipe's end, which a process outside the group may hold off.
struct Stderr {
    kept: Arc<Mutex<Written>>,
    reader: JoinHandle<()>,
}

impl Stderr {
    /// Starts reading `error`.
    #[cfg(unix)]
    fn read(mut error: ChildStderr) -> Self {
        let kept = Arc::new(Mutex::new(Written::default()));
        let into = Arc::clone(&kept);
        let reader = tokio::spawn(async move {
            let mut chunk = vec![0_u8; 4096];
            while let Ok(read) = error.read(&mut chunk).await {
                let Some(read) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
                    break;
                };
                // A lock whose holder panicked still holds whole bytes: `add` leaves no half-made state.
                into.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .add(read);
            }
        });
        Self { kept, reader }
    }

    /// What was written, once the reader had `grace` to read what is in the pipe; the reader is stopped after it.
    async fn written(mut self, grace: Duration) -> Vec<u8> {
        // R4 reason: a pipe still held open has no end to wait for; what was read by then is the answer either way.
        timeout(grace, &mut self.reader).await.ok();
        self.reader.abort();
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .text()
    }
}

/// The first bytes the browser wrote and the last: where a browser that ends at start says why (its fatal line comes
/// before the crash dump that fills the end).
#[derive(Default)]
struct Written {
    head: Vec<u8>,
    tail: Vec<u8>,
}

impl Written {
    #[cfg(unix)]
    fn add(&mut self, mut read: &[u8]) {
        let room = STDERR_HEAD.saturating_sub(self.head.len()).min(read.len());
        if let Some((first, rest)) = read.split_at_checked(room) {
            self.head.extend_from_slice(first);
            read = rest;
        }
        self.tail.extend_from_slice(read);
        if self.tail.len() > STDERR_KEPT {
            self.tail.drain(..self.tail.len() - STDERR_KEPT);
        }
    }

    fn text(&self) -> Vec<u8> {
        let mut text = self.head.clone();
        if !self.tail.is_empty() {
            text.extend_from_slice(b"\n[...]\n");
            text.extend_from_slice(&self.tail);
        }
        text
    }
}

/// Starts `command` as the session's sandbox says, on the CPUs `cpus` allows. On Linux the browser is started from a
/// thread made for it, which ends after the start, so nothing the host keeps is restricted: the thread is held to its
/// share of the CPUs (`cpus`: how many, and where the row of them starts), and under a confined session also restricted
/// by Landlock (writes only in the work folder and the session's temp folder, where its profile is). A child keeps the
/// CPU set and the restriction of the thread that made it, across `exec`, so the browser and every process it starts are
/// held. On macOS the browser is not wrapped in the `sandbox-exec` profile of a command, whose deny-default rules a
/// browser does not start under (SECURITY.md): its own sandbox holds the page; and it is not held to CPUs.
#[cfg(target_os = "linux")]
async fn spawn(
    mut command: Command,
    confine: &Confine,
    cpus: (usize, usize),
) -> Result<(Child, Cpus), PageError> {
    let work = match confine {
        Confine::Work(work) => Some(std::sync::Arc::clone(work)),
        Confine::Unconfined => None,
    };
    let runtime = tokio::runtime::Handle::try_current().map_err(|error| PageError::Start {
        detail: error.to_string(),
    })?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let thread = std::thread::Builder::new()
        .name("tongs-page".to_owned())
        .spawn(move || {
            let _inside = runtime.enter();
            let started = match &work {
                Some(work) => crate::tools::shell::restrict_this_thread(work).map_err(|error| {
                    PageError::Start {
                        detail: error.to_string(),
                    }
                }),
                None => Ok(()),
            }
            .and_then(|()| {
                let held = super::cpus::hold_this_thread(cpus.0, cpus.1);
                command
                    .spawn()
                    .map(|child| (child, held))
                    .map_err(|error| PageError::Start {
                        detail: error.to_string(),
                    })
            });
            // R4 reason: a caller that was dropped is gone; the child comes back in the message and is dropped here,
            // which kills it (`kill_on_drop`).
            sender.send(started).ok();
        })
        .map_err(|error| PageError::Start {
            detail: error.to_string(),
        })?;
    let started = receiver.await.map_err(|_| PageError::Start {
        detail: "the starting thread ended without an answer".to_owned(),
    })?;
    if thread.join().is_err() {
        return Err(PageError::Start {
            detail: "the starting thread failed".to_owned(),
        });
    }
    started
}

/// Starts `command` unconfined and not held to CPUs: see the Linux version for why.
#[cfg(all(unix, not(target_os = "linux")))]
async fn spawn(
    mut command: Command,
    _confine: &Confine,
    _cpus: (usize, usize),
) -> Result<(Child, Cpus), PageError> {
    command
        .spawn()
        .map(|child| (child, Cpus::Free))
        .map_err(|error| PageError::Start {
            detail: error.to_string(),
        })
}

/// The browser's process group, led by the child: killed when it is dropped, so no helper process of the browser
/// outlives the call.
#[cfg(unix)]
struct Group {
    pgid: Option<nix::unistd::Pid>,
}

#[cfg(unix)]
impl Group {
    /// The group `child` leads.
    fn of(child: &Child) -> Result<Self, PageError> {
        let pgid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
            .map(nix::unistd::Pid::from_raw)
            .ok_or_else(|| PageError::Start {
                detail: "the browser has no process id".to_owned(),
            })?;
        Ok(Self { pgid: Some(pgid) })
    }

    /// Kills every process of the group, once.
    fn kill(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            // A group that is already gone is not an error: nothing is left to end.
            nix::sys::signal::killpg(pgid, nix::sys::signal::Signal::SIGKILL).ok();
        }
    }
}

#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The answers that came while other things were waited for, by command id.
#[derive(Default)]
pub(super) struct Answers(BTreeMap<u64, Result<Value, String>>);

impl Answers {
    /// Keeps the answer `incoming` carries.
    pub(super) fn keep(&mut self, id: u64, incoming: Incoming) {
        let answer = match incoming.error {
            Some(error) => Err(error
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| error.to_string(), str::to_owned)),
            None => Ok(incoming.result.unwrap_or(Value::Null)),
        };
        self.0.insert(id, answer);
    }

    /// Takes the answer to `id`, if it came.
    pub(super) fn take(&mut self, id: u64) -> Option<Result<Value, String>> {
        self.0.remove(&id)
    }
}
