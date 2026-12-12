//! The three tasks that own the server's pipes: the writer owns its stdin, the reader its stdout and the process, the
//! drain its stderr. They move the connection's state only through [`Shared`]'s transitions.

use std::fs::File;
use std::io::{self, Read};
use std::process::ExitStatus;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::{EXIT_WAIT, Link, MAX_MESSAGE, Outgoing, STDERR_TAIL, Settled, Shared, Task};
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
/// process ended and the tail of its stderr. While the link is closing the process is waited for beside the output, so
/// that a shutdown sees its exit at once when something the server started holds the output open.
pub(super) async fn read_loop(
    shared: Arc<Shared>,
    stdout: ChildStdout,
    probe: File,
    mut child: Child,
    mut drain: Task,
    answers: mpsc::Sender<Outgoing>,
) {
    let ended = read_messages(&shared, stdout, &probe, &mut child, &answers).await;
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

/// Reads the server's lines until its output ends or it breaks the protocol. From the moment the link closes the
/// process is waited for beside the output: when it exits while the output stays open, the first step of a shutdown is
/// over at once ([`Shared::exited`]) and the reader goes on reading to the end of that output.
async fn read_messages(
    shared: &Shared,
    stdout: ChildStdout,
    probe: &File,
    child: &mut Child,
    answers: &mpsc::Sender<Outgoing>,
) -> Ended {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let limit = u64::try_from(MAX_MESSAGE)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let closing = shared.until(Link::is_closed);
    tokio::pin!(closing);
    let mut watch = Watch::Open;
    loop {
        let mut taken = (&mut reader).take(limit);
        let seen = tokio::select! {
            // The output first: when a process exits, the end of its output is already there to be read, and a server
            // that is gone ends as `Gone`, never as one whose output is held.
            biased;
            read = taken.read_until(b'\n', &mut line) => Seen::Read(read),
            () = &mut closing, if watch == Watch::Open => Seen::LinkClosed,
            waited = child.wait(), if watch == Watch::Closing => Seen::Waited(waited),
            // Reached only when the read above left the reader waiting.
            () = std::future::ready(()), if watch == Watch::Exited => Seen::Waiting,
        };
        let turn = match seen {
            Seen::Read(read) => line_read(shared, &mut line, read, answers),
            Seen::LinkClosed => Turn::Watched(watch.closing()),
            Seen::Waited(waited) => {
                if waited.is_ok() {
                    // It was waited for: a group of its own with no process left is never signalled again.
                    shared.leader_waited_for();
                }
                Turn::Watched(watch.waited(&waited))
            }
            Seen::Waiting => asked(shared, probe, &mut line, answers, watch).await,
        };
        match turn {
            Turn::Over(ended) => return ended,
            Turn::Line => {}
            Turn::Watched(next) => watch = next,
        }
    }
}

/// What one turn of the reader left.
enum Turn {
    /// The output ended, or the protocol broke: how.
    Over(Ended),
    /// A line was handled; the reader goes on as it was.
    Line,
    /// The reader waits for something else from now on.
    Watched(Watch),
}

/// What woke the reader this turn.
enum Seen {
    /// A read of the output ended.
    Read(io::Result<usize>),
    /// The link stopped being open.
    LinkClosed,
    /// The wait for the process ended, as it did.
    Waited(io::Result<ExitStatus>),
    /// The reader waits for the output, and the process is known to be gone.
    Waiting,
}

/// What the reader waits for beside the server's output.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Watch {
    /// The link is open: only the output. A process that exits while its output stays open is not noticed, since a
    /// server may leave its output to a helper and exit while the helper goes on answering through it.
    Open,
    /// The link is closing: the process is waited for too.
    Closing,
    /// The process was waited for and its output is still open: at the next wait for it, the kernel is asked which it is.
    Exited,
    /// Only the output: the first step was told the process is gone, or the process could not be waited for.
    Output,
}

impl Watch {
    /// The link is closing: the process is waited for from here. (The reader sees that once.)
    fn closing(self) -> Self {
        match self {
            Self::Open => Self::Closing,
            Self::Closing | Self::Exited | Self::Output => self,
        }
    }

    /// The wait for the process ended as `waited`. One that failed asks nothing more of the process: as while the link
    /// was open, only its output ends the wait.
    fn waited(self, waited: &io::Result<ExitStatus>) -> Self {
        match (self, waited) {
            (Self::Closing, Ok(_)) => Self::Exited,
            (Self::Closing, Err(_)) => Self::Output,
            // Only a closing reader waits for the process.
            (Self::Open | Self::Exited | Self::Output, _) => self,
        }
    }

    /// From now on only the output is waited for.
    fn output_only(self) -> Self {
        match self {
            Self::Exited => Self::Output,
            Self::Open | Self::Closing | Self::Output => self,
        }
    }
}

/// What a completed read of the output means: its end, a line, or a read that failed.
fn line_read(
    shared: &Shared,
    line: &mut Vec<u8>,
    read: io::Result<usize>,
    answers: &mpsc::Sender<Outgoing>,
) -> Turn {
    match read {
        // A line the server wrote without its newline is handled as at any end.
        Ok(0) => Turn::Over(line_at_end(shared, line, answers)),
        Ok(_) => take_line(shared, line, answers).map_or(Turn::Line, Turn::Over),
        Err(error) => Turn::Over(Ended::Broke(format!(
            "wrote output that could not be read ({})",
            error.kind()
        ))),
    }
}

/// The end of the output is here: the line being read, if any, is handled as at any end.
fn line_at_end(shared: &Shared, line: &mut Vec<u8>, answers: &mpsc::Sender<Outgoing>) -> Ended {
    take_line(shared, line, answers).unwrap_or(Ended::OutputClosed)
}

/// Handles the line read: over the message bound it breaks the protocol, else it is dispatched. The line is forgotten
/// after, so a read that another wait cut short goes on from where it was.
fn take_line(
    shared: &Shared,
    line: &mut Vec<u8>,
    answers: &mpsc::Sender<Outgoing>,
) -> Option<Ended> {
    let broke = (line.len() > MAX_MESSAGE)
        .then(|| format!("sent a message over {MAX_MESSAGE} bytes"))
        .or_else(|| dispatch(shared, line, answers).err());
    line.clear();
    broke.map(Ended::Broke)
}

/// The reader waits for the output and the process is gone: the kernel is asked, through the second handle of the pipe,
/// what that wait is for. The reader's own handle reports through the runtime's driver, which may not have noticed the
/// end the kernel already made; the second handle reads the pipe as it is.
async fn asked(
    shared: &Shared,
    probe: &File,
    line: &mut Vec<u8>,
    answers: &mpsc::Sender<Outgoing>,
    watch: Watch,
) -> Turn {
    match peek(probe) {
        Ok(Peek::Ended) => Turn::Over(line_at_end(shared, line, answers)),
        Ok(Peek::Held) => {
            shared.exited();
            Turn::Watched(watch.output_only())
        }
        Ok(Peek::Byte(byte)) => {
            // The reader's buffer is empty at a wait, so the byte is the next of the line being read.
            let turn = if byte == b'\n' {
                line_read(shared, line, Ok(1), answers)
            } else {
                line.push(byte);
                Turn::Line
            };
            // Let the reader's own read take what follows: one byte a turn is slow, and a task that never returns to the
            // runtime holds back the writer and the drain.
            tokio::task::yield_now().await;
            turn
        }
        // Nothing more is asked of this handle. The reader's own read of the same pipe fails the same way, and names
        // the kind; until then the output ends the wait, as it would have without the question.
        Err(_) => Turn::Watched(watch.output_only()),
    }
}

/// What the second handle says of the server's output.
#[derive(Debug)]
enum Peek {
    /// Nothing holds the output open any more: its end is here.
    Ended,
    /// Something holds it open and has written nothing more.
    Held,
    /// A byte is waiting: the output goes on.
    Byte(u8),
}

/// Asks the kernel, without waiting, what is at the end of the server's output. Called only at a wait of the reader,
/// when its buffer is empty: a byte this takes is the next of the stream and is given to the reader's line.
fn peek(probe: &File) -> io::Result<Peek> {
    loop {
        let mut byte = [0_u8];
        let peeked = match (&*probe).read(&mut byte) {
            Ok(0) => Peek::Ended,
            Ok(_) => {
                let [byte] = byte;
                Peek::Byte(byte)
            }
            // The pipe is non-blocking, as the reader's own handle: no byte and no end means a process holds it open.
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Peek::Held,
            // A signal cut the question short: that is no answer, so the question is put again.
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        return Ok(peeked);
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

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsFd, BorrowedFd};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use tokio::process::Command;
    use tokio::time::sleep;

    use super::{Peek, peek};

    /// How long the end of a pipe may take to come after its last writer is gone: a hang's bound, never a speed.
    // PIN(2026-12-12): the kernel closes a process's end of a pipe before the process can be waited for, so the end
    // is there at once. Another thread of this binary may fork while the pipe is being made, and until that child
    // execs it holds a copy of the writing end: under a load of 100 that outlasted a kill and a wait in 20 of 120
    // runs beside the other tests of this crate, and in 0 of 120 alone. The bound is what `server.rs`'s tests give
    // a process to be reaped: five seconds.
    const ENDED_WITHIN: Duration = Duration::from_secs(5);

    /// A second handle of the pipe `fd` reads, as the server's is made: the same open file, by another descriptor.
    fn second(fd: BorrowedFd<'_>) -> File {
        fd.try_clone_to_owned()
            .map(File::from)
            .expect("a second handle")
    }

    /// Waits up to [`ENDED_WITHIN`] for the end of the pipe `probe` reads, which no process this test started holds.
    async fn ended(probe: &File) {
        let until = Instant::now() + ENDED_WITHIN;
        loop {
            let answer = peek(probe);
            if matches!(answer, Ok(Peek::Ended)) {
                return;
            }
            assert!(
                Instant::now() < until,
                "the end of the pipe is there once nothing holds its writing end: got {answer:?}"
            );
            sleep(Duration::from_millis(1)).await;
        }
    }

    #[tokio::test]
    async fn the_kernel_is_asked_without_waiting_what_is_at_the_end_of_the_output() {
        let (mut reader, mut writer) = std::io::pipe().expect("a pipe");
        let probe = second(reader.as_fd());
        writer.write_all(b"a").expect("write a byte");
        assert!(
            matches!(peek(&probe), Ok(Peek::Byte(b'a'))),
            "a byte that waited is the next of the stream"
        );
        writer.write_all(b"b").expect("write a byte");
        drop(writer);
        assert!(
            matches!(peek(&probe), Ok(Peek::Byte(b'b'))),
            "the bytes before an end come before it"
        );
        ended(&probe).await;
        let mut text = String::new();
        let read = reader.read_to_string(&mut text).expect("read the rest");
        assert_eq!(
            (read, text.as_str()),
            (0, ""),
            "the reader's own handle sees the same end"
        );
    }

    #[tokio::test]
    async fn an_output_a_process_holds_open_ends_once_the_process_was_waited_for() {
        // A process that holds its stdout open and writes nothing: its pipe is non-blocking, as the pipes of a server
        // the client starts are.
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("start a process that holds a pipe open");
        let stdout = child.stdout.take().expect("its output is piped");
        let probe = second(stdout.as_fd());
        drop(stdout);
        assert!(
            matches!(peek(&probe), Ok(Peek::Held)),
            "a writer is there and wrote nothing: the question returns at once with that answer"
        );
        child.kill().await.expect("end the sleeper");
        child.wait().await.expect("wait for it");
        ended(&probe).await;
    }
}
