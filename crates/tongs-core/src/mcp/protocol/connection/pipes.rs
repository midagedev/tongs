//! The three tasks that own the server's pipes: the writer owns its stdin, the reader its stdout and the process, the
//! drain its stderr. They move the connection's state only through [`Shared`]'s transitions.

use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::{EXIT_WAIT, MAX_MESSAGE, Outgoing, STDERR_TAIL, Settled, Shared, Task};
use crate::mcp::error::{McpError, ServerExit};
use crate::mcp::rpc::{self, Incoming, PeerNotice};

/// Writes queued lines to the server's input in order, until the queue closes or asks to close the input.
pub(super) async fn write_loop(
    shared: Arc<Shared>,
    mut stdin: ChildStdin,
    mut queue: mpsc::Receiver<Outgoing>,
) {
    while let Some(outgoing) = queue.recv().await {
        let Outgoing::Line(line) = outgoing else {
            return;
        };
        let written = match stdin.write_all(&line).await {
            Ok(()) => stdin.flush().await,
            Err(error) => Err(error),
        };
        if written.is_err() {
            // The server stopped reading. If it exited, the reader names how; give it the time to.
            if timeout(EXIT_WAIT, shared.until_gone()).await.is_err() {
                // The reason that stays is the link's own; this one only closes an open link.
                shared.close(McpError::Exited {
                    server: shared.server.clone(),
                    how: ServerExit::InputClosed,
                    stderr: shared.stderr_tail(),
                });
                shared.kill();
            }
            return;
        }
    }
}

/// Keeps the last [`STDERR_TAIL`] bytes of the server's stderr, reading it to the end so the server never blocks on
/// a full pipe. Nothing of it reaches the terminal.
pub(super) async fn drain_stderr(shared: Arc<Shared>, mut stderr: ChildStderr) {
    let mut chunk = vec![0_u8; 8 * 1024];
    while let Ok(count @ 1..) = stderr.read(&mut chunk).await {
        let mut tail = shared.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        tail.extend(chunk.get(..count).unwrap_or_default());
        let excess = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..excess);
    }
}

/// Reads the server's messages until its output ends or it breaks the protocol, then records the death with how the
/// process ended and the tail of its stderr.
pub(super) async fn read_loop(
    shared: Arc<Shared>,
    stdout: ChildStdout,
    mut child: Child,
    mut drain: Task,
    answers: mpsc::Sender<Outgoing>,
) {
    let ended = read_messages(&shared, stdout, &answers).await;
    let server = shared.server.clone();
    let death = match ended {
        Ended::Broke(detail) => {
            shared.kill();
            drain.finish_within(EXIT_WAIT).await;
            McpError::Protocol {
                server,
                detail,
                stderr: shared.stderr_tail(),
            }
        }
        Ended::OutputClosed => {
            let how = match timeout(EXIT_WAIT, child.wait()).await {
                Ok(Ok(status)) => exit_of(status),
                Ok(Err(_)) | Err(_) => ServerExit::OutputClosed,
            };
            // The leader is waited for: what is left of its group goes now, and the group is released.
            shared.kill();
            drain.finish_within(EXIT_WAIT).await;
            McpError::Exited {
                server,
                how,
                stderr: shared.stderr_tail(),
            }
        }
    };
    shared.gone(death);
    // Reap a process that was killed above; one that exited was reaped by the wait.
    timeout(EXIT_WAIT, child.wait()).await.ok();
}

/// How the server's output ended.
enum Ended {
    /// It closed.
    OutputClosed,
    /// A line broke the protocol: what it was.
    Broke(String),
}

/// Dispatches every line until the output ends.
async fn read_messages(
    shared: &Shared,
    stdout: ChildStdout,
    answers: &mpsc::Sender<Outgoing>,
) -> Ended {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let limit = u64::try_from(MAX_MESSAGE)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    loop {
        line.clear();
        match (&mut reader).take(limit).read_until(b'\n', &mut line).await {
            Ok(0) => return Ended::OutputClosed,
            Ok(_) if line.len() > MAX_MESSAGE => {
                return Ended::Broke(format!("sent a message over {MAX_MESSAGE} bytes"));
            }
            Ok(_) => {
                if let Err(detail) = dispatch(shared, &line, answers) {
                    return Ended::Broke(detail);
                }
            }
            Err(error) => {
                return Ended::Broke(format!(
                    "wrote output that could not be read ({})",
                    error.kind()
                ));
            }
        }
    }
}

/// How an exit status reads.
fn exit_of(status: std::process::ExitStatus) -> ServerExit {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return ServerExit::Signal(signal);
        }
    }
    status
        .code()
        .map_or(ServerExit::OutputClosed, ServerExit::Code)
}

/// Handles one line: replies go to their requests, requests from the server are answered, `list_changed` is
/// counted. The `Err` ends the connection as a protocol error.
fn dispatch(shared: &Shared, line: &[u8], answers: &mpsc::Sender<Outgoing>) -> Result<(), String> {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Ok(());
    }
    let text = std::str::from_utf8(line).map_err(|_| "sent bytes that are not UTF-8".to_owned())?;
    for message in rpc::parse(text)? {
        match message {
            Incoming::Reply { id, outcome } => {
                let settled = match outcome {
                    Ok(result) => Settled::Answered(result),
                    Err(error) => Settled::Refused(error),
                };
                shared.reply(id, settled)?;
            }
            Incoming::Request { id, request } => {
                // Never awaited here: a reader that waits on the writer can deadlock with a server that waits on us.
                if answers
                    .try_send(Outgoing::Line(rpc::answer(id, request)))
                    .is_err()
                {
                    shared.unsent_answers.fetch_add(1, Ordering::Relaxed);
                }
            }
            Incoming::Notification(PeerNotice::ToolsListChanged) => {
                shared.list_changed.fetch_add(1, Ordering::Relaxed);
            }
            Incoming::Notification(PeerNotice::Other) => {}
        }
    }
    Ok(())
}
