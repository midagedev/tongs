//! A raw HTTP/1.1 server for the tests a fake cannot serve: it lets the test write any bytes, split anywhere, with any
//! pause, and see what the client sent and when it left.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

/// A request as it arrived.
#[derive(Clone, Debug)]
pub(super) struct Request {
    /// The request line and the headers, as text, with their line ends.
    pub(super) head: String,
    pub(super) body: Vec<u8>,
}

impl Request {
    pub(super) fn request_line(&self) -> &str {
        self.head.lines().next().unwrap_or_default()
    }

    /// The value of a header, by name, case-insensitively.
    pub(super) fn header(&self, name: &str) -> Option<String> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    }
}

/// One accepted connection, as the server side sees it.
pub(super) struct Conn {
    stream: TcpStream,
    pending: Vec<u8>,
}

impl Conn {
    /// Reads the next request, or `None` when the client closed the connection before sending one.
    pub(super) async fn request(&mut self) -> io::Result<Option<Request>> {
        loop {
            if let Some(end) = self.pending.windows(4).position(|w| w == b"\r\n\r\n") {
                let head_len = end + 4;
                let head = String::from_utf8_lossy(&self.pending[..head_len]).into_owned();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (key, value) = line.split_once(':')?;
                        key.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                while self.pending.len() < head_len + length {
                    if self.fill().await? == 0 {
                        return Ok(None);
                    }
                }
                let body = self.pending[head_len..head_len + length].to_vec();
                self.pending.drain(..head_len + length);
                return Ok(Some(Request { head, body }));
            }
            if self.fill().await? == 0 {
                return Ok(None);
            }
        }
    }

    async fn fill(&mut self) -> io::Result<usize> {
        let mut buffer = [0_u8; 8192];
        let read = self.stream.read(&mut buffer).await?;
        self.pending.extend_from_slice(&buffer[..read]);
        Ok(read)
    }

    /// Writes bytes as they are, and flushes.
    pub(super) async fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes).await?;
        self.stream.flush().await
    }

    /// The head of a streaming 200 answer with a chunked body.
    pub(super) async fn start_stream(&mut self) -> io::Result<()> {
        self.send(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").await
    }

    /// One HTTP chunk of the body: a TCP segment boundary of the test's choosing, inside an event or between two.
    pub(super) async fn chunk(&mut self, payload: &str) -> io::Result<()> {
        self.send(format!("{:x}\r\n{payload}\r\n", payload.len()).as_bytes())
            .await
    }

    /// The closing chunk: the body is complete and the connection stays open for another request.
    pub(super) async fn end_chunks(&mut self) -> io::Result<()> {
        self.send(b"0\r\n\r\n").await
    }

    /// A whole answer with a `Content-Length` body.
    pub(super) async fn respond(
        &mut self,
        status_line: &str,
        headers: &[&str],
        body: &[u8],
    ) -> io::Result<()> {
        let mut text = format!(
            "HTTP/1.1 {status_line}\r\ncontent-length: {}\r\n",
            body.len()
        );
        for header in headers {
            text.push_str(header);
            text.push_str("\r\n");
        }
        text.push_str("\r\n");
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(body);
        self.send(&bytes).await
    }

    /// Whether the client closes its end within `limit`: a read that returns 0 bytes, or fails.
    pub(super) async fn client_left_within(&mut self, limit: Duration) -> bool {
        let mut buffer = [0_u8; 1024];
        timeout(limit, async {
            loop {
                match self.stream.read(&mut buffer).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
            }
        })
        .await
        .is_ok()
    }

    /// Closes the connection now, with nothing more written: to a client reading a chunked body, a cut.
    pub(super) async fn hang_up(mut self) {
        // The peer may be gone already; either way the connection is over.
        self.stream.shutdown().await.ok();
    }
}

/// A listener on loopback whose accept loop is one task, owned here and aborted with the server.
pub(super) struct RawServer {
    addr: SocketAddr,
    accept: JoinHandle<()>,
}

impl RawServer {
    /// Serves each accepted connection with `handler(index, connection)`, `index` counting connections from 0.
    pub(super) async fn start<F, Fut>(handler: F) -> io::Result<Self>
    where
        F: Fn(usize, Conn) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let handler = Arc::new(handler);
        let accept = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            let mut index = 0;
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let handler = Arc::clone(&handler);
                let conn = Conn {
                    stream,
                    pending: Vec::new(),
                };
                connections.spawn(async move { handler(index, conn).await });
                index += 1;
            }
        });
        Ok(Self { addr, accept })
    }

    pub(super) fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for RawServer {
    fn drop(&mut self) {
        // The connections are the accept task's JoinSet, which aborts them when the task goes.
        self.accept.abort();
    }
}
