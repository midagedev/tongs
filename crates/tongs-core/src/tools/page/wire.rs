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

#[cfg(unix)]
pub(super) const REMAP: &str = r#"exec "$0" "$@" 3<&0 4>&1 0</dev/null 1>&2"#;

// PIN(2026-12-12): design value: a 1280×800 png screenshot is about 0.3 MB [m: the round's probe], 0.4 MB in base64; 32 MiB
// holds a hundred times that, and a browser that sends more is not answering the protocol.
const MESSAGE_MAX: usize = 32 << 20;

const READ_CHUNK: usize = 64 * 1024;

#[cfg(unix)]
const STDERR_KEPT: usize = 2048;

// PIN(2026-12-13): design value; a fatal line with its explanation is about 900 bytes [m: "No usable sandbox!" from a
// Chromium run as a user on a machine that restricts user namespaces].
#[cfg(unix)]
const STDERR_HEAD: usize = 2048;

// PIN(2026-12-13): design value: the bytes are in the pipe already; a helper process the browser started may keep the
// pipe open, so its end is not waited for.
const AFTER_EXIT: Duration = Duration::from_millis(100);

// PIN(2026-12-13): design value: the bytes are in the pipe already and read in microseconds; a process that left the
// group (a crash handler, a helper that started its own) may keep the pipe open, so its end is not waited for. 1 s, not
// the 100 ms of `AFTER_EXIT`: [d] a process held to a share of a core runs in slices of a period (100 ms by default,
// 1 s in the round's slow-machine runs), so a reader can wait most of one period for its turn.
const AFTER_KILL: Duration = Duration::from_secs(1);

#[derive(Debug, Deserialize)]
pub(super) struct Incoming {
    pub(super) id: Option<u64>,
    pub(super) method: Option<String>,
    #[serde(rename = "sessionId")]
    pub(super) session: Option<String>,
    pub(super) result: Option<Value>,
    pub(super) error: Option<Value>,
    pub(super) params: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Quiet {
    Deadline,
    Closed,
    Exited(String),
}

pub(super) struct Wire {
    child: Child,
    #[cfg(unix)]
    group: Group,
    input: ChildStdin,
    output: ChildStdout,
    buffer: Vec<u8>,
    next: u64,
    stderr: Stderr,
    exited: Option<(ExitStatus, bool)>,
    cpus: Cpus,
}

pub(super) struct Start<'a> {
    pub(super) program: &'a Path,
    pub(super) arguments: Vec<String>,
    pub(super) env: Vec<(String, String)>,
    pub(super) confine: &'a Confine,
    pub(super) cwd: PathBuf,
    pub(super) cpus: (usize, usize),
}

impl Wire {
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

    pub(super) const fn cpus(&self) -> Cpus {
        self.cpus
    }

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

    pub(super) fn exited(&self) -> Option<String> {
        self.exited.map(|(status, _)| status.to_string())
    }

    pub(super) async fn end(mut self, deadline: Instant) -> Vec<u8> {
        if self.send("Browser.close", json!({}), None).await.is_ok() {
            // WHY: the wait is bounded and the group is killed after it whatever it answered.
            timeout_at(deadline, self.child.wait()).await.ok();
        }
        #[cfg(unix)]
        self.group.kill();
        #[cfg(not(unix))]
        self.child.start_kill().ok();
        // WHY: the child is reaped here; the kill above ended it.
        self.child.wait().await.ok();
        self.stderr.written(AFTER_KILL).await
    }

    pub(super) async fn kill(mut self) -> Vec<u8> {
        #[cfg(unix)]
        self.group.kill();
        #[cfg(not(unix))]
        self.child.start_kill().ok();
        self.child.wait().await.ok();
        self.stderr.written(AFTER_KILL).await
    }
}

struct Stderr {
    kept: Arc<Mutex<Written>>,
    reader: JoinHandle<()>,
}

impl Stderr {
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
                // WHY: a lock whose holder panicked still holds whole bytes: `add` leaves no half-made state.
                into.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .add(read);
            }
        });
        Self { kept, reader }
    }

    async fn written(mut self, grace: Duration) -> Vec<u8> {
        // WHY: a pipe still held open has no end to wait for; what was read by then is the answer either way.
        timeout(grace, &mut self.reader).await.ok();
        self.reader.abort();
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .text()
    }
}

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
            // WHY: a caller that was dropped is gone; the child comes back in the message and is dropped here,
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

#[cfg(unix)]
struct Group {
    pgid: Option<nix::unistd::Pid>,
}

#[cfg(unix)]
impl Group {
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

    fn kill(&mut self) {
        if let Some(pgid) = self.pgid.take() {
            // WHY: a group that is already gone is not an error: nothing is left to end.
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

#[derive(Default)]
pub(super) struct Answers(BTreeMap<u64, Result<Value, String>>);

impl Answers {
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

    pub(super) fn take(&mut self, id: u64) -> Option<Result<Value, String>> {
        self.0.remove(&id)
    }
}
