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
            if timeout(EXIT_WAIT, shared.until_gone()).await.is_err() {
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

pub(super) async fn drain_stderr(shared: Arc<Shared>, mut stderr: ChildStderr) {
    let mut chunk = vec![0_u8; 8 * 1024];
    while let Ok(count @ 1..) = stderr.read(&mut chunk).await {
        let mut tail = shared.stderr.lock().unwrap_or_else(PoisonError::into_inner);
        tail.extend(chunk.get(..count).unwrap_or_default());
        let excess = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..excess);
    }
}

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
    // WHY: reap a process that was killed above; one that exited was reaped by the wait.
    timeout(EXIT_WAIT, child.wait()).await.ok();
}

enum Ended {
    OutputClosed,
    Broke(String),
}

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
            biased;
            read = taken.read_until(b'\n', &mut line) => Seen::Read(read),
            () = &mut closing, if watch == Watch::Open => Seen::LinkClosed,
            waited = child.wait(), if watch == Watch::Closing => Seen::Waited(waited),
            () = std::future::ready(()), if watch == Watch::Exited => Seen::Waiting,
        };
        let turn = match seen {
            Seen::Read(read) => line_read(shared, &mut line, read, answers),
            Seen::LinkClosed => Turn::Watched(watch.closing()),
            Seen::Waited(waited) => {
                if waited.is_ok() {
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

enum Turn {
    Over(Ended),
    Line,
    Watched(Watch),
}

enum Seen {
    Read(io::Result<usize>),
    LinkClosed,
    Waited(io::Result<ExitStatus>),
    Waiting,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Watch {
    Open,
    Closing,
    Exited,
    Output,
}

impl Watch {
    fn closing(self) -> Self {
        match self {
            Self::Open => Self::Closing,
            Self::Closing | Self::Exited | Self::Output => self,
        }
    }

    fn waited(self, waited: &io::Result<ExitStatus>) -> Self {
        match (self, waited) {
            (Self::Closing, Ok(_)) => Self::Exited,
            (Self::Closing, Err(_)) => Self::Output,
            (Self::Open | Self::Exited | Self::Output, _) => self,
        }
    }

    fn output_only(self) -> Self {
        match self {
            Self::Exited => Self::Output,
            Self::Open | Self::Closing | Self::Output => self,
        }
    }
}

fn line_read(
    shared: &Shared,
    line: &mut Vec<u8>,
    read: io::Result<usize>,
    answers: &mpsc::Sender<Outgoing>,
) -> Turn {
    match read {
        Ok(0) => Turn::Over(line_at_end(shared, line, answers)),
        Ok(_) => take_line(shared, line, answers).map_or(Turn::Line, Turn::Over),
        Err(error) => Turn::Over(Ended::Broke(format!(
            "wrote output that could not be read ({})",
            error.kind()
        ))),
    }
}

fn line_at_end(shared: &Shared, line: &mut Vec<u8>, answers: &mpsc::Sender<Outgoing>) -> Ended {
    take_line(shared, line, answers).unwrap_or(Ended::OutputClosed)
}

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
            let turn = if byte == b'\n' {
                line_read(shared, line, Ok(1), answers)
            } else {
                line.push(byte);
                Turn::Line
            };
            tokio::task::yield_now().await;
            turn
        }
        Err(_) => Turn::Watched(watch.output_only()),
    }
}

#[derive(Debug)]
enum Peek {
    Ended,
    Held,
    Byte(u8),
}

fn peek(probe: &File) -> io::Result<Peek> {
    loop {
        let mut byte = [0_u8];
        let peeked = match (&*probe).read(&mut byte) {
            Ok(0) => Peek::Ended,
            Ok(_) => {
                let [byte] = byte;
                Peek::Byte(byte)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Peek::Held,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        return Ok(peeked);
    }
}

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

    // PIN(2026-12-12): the kernel closes a process's end of a pipe before the process can be waited for, so the end
    // is there at once. Another thread of this binary may fork while the pipe is being made, and until that child
    // execs it holds a copy of the writing end: under a load of 100 that outlasted a kill and a wait in 20 of 120
    // runs beside the other tests of this crate, and in 0 of 120 alone. The bound is what `server.rs`'s tests give
    // a process to be reaped: five seconds.
    const ENDED_WITHIN: Duration = Duration::from_secs(5);

    fn second(fd: BorrowedFd<'_>) -> File {
        fd.try_clone_to_owned()
            .map(File::from)
            .expect("a second handle")
    }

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
