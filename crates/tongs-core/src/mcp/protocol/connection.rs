//! One running server and the JSON-RPC connection to it: one writer task owns its stdin, one reader task owns its
//! stdout and the process, one drain task keeps the last bytes of its stderr. Requests are matched to replies by id, so
//! calls to one server overlap freely.
//!
//! Two state machines ([`link`]), each one enum moved only by its named transitions:
//! - [`Link`], the connection's life: `Open` (taking requests, with the table of calls in flight), `Closing` (dead to
//!   callers, the process winding down), `Exited` (the process has exited and something it started holds its output
//!   open: the reader is still reading), `Gone` (the reader has ended). The first reason it dies with stays.
//! - [`CallState`](link::CallState), one call's life in that table: `Unsent`, `Sent`, `Abandoned`. A call leaves the table with its
//!   outcome ([`Settled`]: answered, refused, orphaned by the server's end) or when it is given up before the server
//!   saw it.

mod link;
mod pipes;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde_json::value::RawValue;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::sync::CancellationToken;

use self::link::{Delivery, Link, Settled};
use self::pipes::{drain_stderr, read_loop, write_loop};
use super::Request;
use crate::mcp::child::{ProcessGroup, Spawned};
use crate::mcp::error::{McpError, ServerExit};
use crate::mcp::name::ServerName;
use crate::mcp::rpc::{self, GiveUp, IdSource, Notice, RequestId, RpcError};

/// The longest line a server may write: a message over it ends the connection by name.
// PIN(2026-12-10): design value; a tool result is cut to its output cap after it arrives, and 16 MiB still holds a
// result with a few images in base64.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

/// How many lines may wait for the writer.
// PIN(2026-12-10): design value; requests are small and the writer only waits on the server's pipe.
const QUEUE: usize = 64;

/// How many of the last stderr bytes are kept for error messages.
// PIN(2026-12-10): design value; the last lines of a crash, short enough to print.
const STDERR_TAIL: usize = 1024;

/// How long a server whose output ended has to exit, and how long its stderr is read after that.
// PIN(2026-12-10): design value; a process that closed its output is exiting, and its stderr closes with it.
const EXIT_WAIT: Duration = Duration::from_secs(2);

/// How a server stood when the first step of its end was over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::mcp) enum AfterClose {
    /// It exited and its output ended: there is nothing left to end.
    Gone,
    /// Its process exited, but something it started holds its output open: the server is not gone, and its group is
    /// left to be ended.
    Exited,
    /// Its process was still running when the wait for it ran out.
    Running,
}

/// What the writer task takes.
enum Outgoing {
    /// One message, with its newline.
    Line(Vec<u8>),
    /// Close the server's input: the graceful end of a stdio server.
    Close,
}

/// Why a request got no result.
#[derive(Debug)]
pub(in crate::mcp) enum CallError {
    /// The token fired.
    Cancelled,
    /// The deadline passed.
    TimedOut,
    /// The connection died, with its reason.
    Orphaned(McpError),
    /// The server answered with a JSON-RPC error.
    Refused(RpcError),
}

/// Why a notification was not queued.
#[derive(Debug)]
pub(super) enum NotifyError {
    /// The deadline passed with the writer's queue full.
    TimedOut,
    /// The connection died, with its reason.
    Orphaned(McpError),
}

/// What ends a call a caller gave up on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Halt {
    Cancelled,
    TimedOut,
}

impl Halt {
    const fn reason(self) -> GiveUp {
        match self {
            Self::Cancelled => GiveUp::Cancelled,
            Self::TimedOut => GiveUp::TimedOut,
        }
    }

    const fn error(self) -> CallError {
        match self {
            Self::Cancelled => CallError::Cancelled,
            Self::TimedOut => CallError::TimedOut,
        }
    }
}

/// Whether a server still serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    /// It takes calls.
    Live,
    /// It stopped: every call to its tools fails with this reason.
    Dead(McpError),
}

/// Counts of what happened on the connection that changes nothing a call returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McpStats {
    /// `notifications/tools/list_changed` received. The tool list is frozen at connect, so none is applied.
    pub list_changed: u64,
    /// Replies to requests tongs had already given up (cancelled, timed out, dropped), ignored as MCP asks.
    pub late_replies: u64,
    /// `notifications/cancelled` that could not be queued (the writer's queue was full or closed).
    pub unsent_cancels: u64,
    /// Answers to the server's own requests that could not be queued.
    pub unsent_answers: u64,
}

/// What the tasks and the handle share.
struct Shared {
    server: ServerName,
    ids: IdSource,
    link: Mutex<Link>,
    /// Rung on every move of `link` to `Closing`, `Exited` or `Gone`; it carries no state.
    moved: Notify,
    stderr: Mutex<VecDeque<u8>>,
    group: Mutex<ProcessGroup>,
    list_changed: AtomicU64,
    late_replies: AtomicU64,
    unsent_cancels: AtomicU64,
    unsent_answers: AtomicU64,
}

impl Shared {
    fn link(&self) -> MutexGuard<'_, Link> {
        self.link.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn count_late(&self, late: u64) {
        self.late_replies.fetch_add(late, Ordering::Relaxed);
    }

    /// See [`Link::close`]; returns the reason the link died with, which is `reason` only if it was open.
    fn close(&self, reason: McpError) -> McpError {
        let closed = self.link().close(reason);
        self.count_late(closed.late);
        self.moved.notify_waiters();
        closed.reason
    }

    /// See [`Link::exited`].
    fn exited(&self) {
        self.link().exited();
        self.moved.notify_waiters();
    }

    /// See [`Link::gone`].
    fn gone(&self, reason: McpError) {
        let late = self.link().gone(reason);
        self.count_late(late);
        self.moved.notify_waiters();
    }

    /// See [`Link::reply`].
    fn reply(&self, id: RequestId, settled: Settled) -> Result<(), String> {
        let delivery = self.link().reply(id, settled)?;
        match delivery {
            Delivery::Delivered => {}
            Delivery::Late => self.count_late(1),
        }
        Ok(())
    }

    /// Returns once `standing` holds of the link.
    async fn until(&self, standing: fn(&Link) -> bool) {
        loop {
            // Listening before looking: a move between the look and the wait still wakes it.
            let moved = self.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            if standing(&self.link()) {
                return;
            }
            moved.await;
        }
    }

    /// Returns once the link is `Gone`.
    async fn until_gone(&self) {
        self.until(Link::is_gone).await;
    }

    /// How the first step of a shutdown left the server, read from the link: a wait that ran out leaves it `Closing`.
    fn after_close(&self) -> AfterClose {
        match *self.link() {
            Link::Open { .. } | Link::Closing { .. } => AfterClose::Running,
            Link::Exited { .. } => AfterClose::Exited,
            Link::Gone { .. } => AfterClose::Gone,
        }
    }

    fn stderr_tail(&self) -> String {
        let tail: Vec<u8> = self
            .stderr
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect();
        // A cut inside a character leaves continuation bytes first; they belong to the dropped part.
        let start = tail
            .iter()
            .take(3)
            .take_while(|byte| *byte & 0b1100_0000 == 0b1000_0000)
            .count();
        String::from_utf8_lossy(tail.get(start..).unwrap_or_default())
            .trim()
            .to_owned()
    }

    fn terminate(&self) {
        self.group
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .terminate();
    }

    fn kill(&self) {
        self.group
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .kill();
    }

    /// See [`ProcessGroup::leader_waited_for`].
    fn leader_waited_for(&self) {
        self.group
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .leader_waited_for();
    }
}

/// A spawned task that is aborted when its handle is dropped (R20: every task has an owner).
struct Task(JoinHandle<()>);

impl Task {
    fn spawn(work: impl Future<Output = ()> + Send + 'static) -> Self {
        Self::spawn_boxed(Box::pin(work))
    }

    #[inline(never)]
    fn spawn_boxed(work: std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'static>>) -> Self {
        Self(tokio::spawn(work))
    }

    /// Waits up to `limit` for the task to finish; it is aborted on drop if it has not.
    async fn finish_within(&mut self, limit: Duration) {
        // A task that does not finish in time is aborted by the drop; a panicked one has nothing more to give.
        timeout(limit, &mut self.0).await.ok();
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The connection to one running server. Dropped, the process group is killed and the tasks are aborted.
pub(super) struct Connection {
    shared: Arc<Shared>,
    outgoing: mpsc::Sender<Outgoing>,
    _reader: Task,
    _writer: Task,
}

impl Connection {
    /// Starts the tasks over a spawned server.
    pub(super) fn start(server: ServerName, spawned: Spawned) -> Self {
        let Spawned {
            child,
            stdin,
            stdout,
            stderr,
            probe,
            group,
        } = spawned;
        let shared = Arc::new(Shared {
            server,
            ids: IdSource::new(),
            link: Mutex::new(Link::Open {
                calls: BTreeMap::new(),
            }),
            moved: Notify::new(),
            stderr: Mutex::new(VecDeque::with_capacity(STDERR_TAIL)),
            group: Mutex::new(group),
            list_changed: AtomicU64::new(0),
            late_replies: AtomicU64::new(0),
            unsent_cancels: AtomicU64::new(0),
            unsent_answers: AtomicU64::new(0),
        });
        let (outgoing, queue) = mpsc::channel(QUEUE);
        let drain = Task::spawn(drain_stderr(Arc::clone(&shared), stderr));
        let reader = Task::spawn(read_loop(
            Arc::clone(&shared),
            stdout,
            probe,
            child,
            drain,
            outgoing.clone(),
        ));
        let writer = Task::spawn(write_loop(Arc::clone(&shared), stdin, queue));
        Self {
            shared,
            outgoing,
            _reader: reader,
            _writer: writer,
        }
    }

    /// Returns a weak process-group killer that does not keep `Connection` or its background tasks alive.
    pub(super) fn group_kill(&self) -> GroupKill {
        GroupKill(Arc::downgrade(&self.shared))
    }

    /// The server's name.
    pub(super) fn server(&self) -> &ServerName {
        &self.shared.server
    }

    /// Whether the server still serves.
    pub(super) fn state(&self) -> ServerState {
        self.shared.link().state()
    }

    /// The last bytes the server wrote to stderr, as text.
    pub(super) fn stderr_tail(&self) -> String {
        self.shared.stderr_tail()
    }

    /// The counters.
    pub(super) fn stats(&self) -> McpStats {
        let shared = &self.shared;
        McpStats {
            list_changed: shared.list_changed.load(Ordering::Relaxed),
            late_replies: shared.late_replies.load(Ordering::Relaxed),
            unsent_cancels: shared.unsent_cancels.load(Ordering::Relaxed),
            unsent_answers: shared.unsent_answers.load(Ordering::Relaxed),
        }
    }

    /// Sends `request` and waits for its result until `deadline`.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires or the deadline passes, the call is given up ([`CallState::give_up`](link::CallState::give_up): cancelled at the
    /// server once its line is out, as its method allows) and a late reply is ignored. Dropped, the same with the
    /// reason "dropped", the notice queued only if the writer has room ([`McpStats::unsent_cancels`] counts the rest).
    pub(super) async fn request(
        &self,
        request: &Request<'_>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Box<RawValue>, CallError> {
        let method = request.method();
        let id = self.shared.ids.next();
        let (waiter, outcome) = oneshot::channel();
        self.shared
            .link()
            .register(id, method, waiter)
            .map_err(CallError::Orphaned)?;
        let pending = Pending {
            connection: self,
            id,
        };
        let line = rpc::request(id, method, &request.params());
        let expiry = sleep_until(deadline);
        tokio::pin!(expiry);
        // `Sender::send` in a `select!` either queued the line or did not; it never half-queues it.
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(pending.give_up(Halt::Cancelled)),
            () = &mut expiry => return Err(pending.give_up(Halt::TimedOut)),
            queued = self.outgoing.send(Outgoing::Line(line)) => match queued {
                Ok(()) => self.shared.link().sent(id),
                Err(_) => return Err(CallError::Orphaned(self.ended_reason())),
            },
        }
        let settled = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(pending.give_up(Halt::Cancelled)),
            () = &mut expiry => return Err(pending.give_up(Halt::TimedOut)),
            settled = outcome => settled,
        };
        match settled {
            Ok(Settled::Answered(result)) => Ok(result),
            Ok(Settled::Refused(error)) => Err(CallError::Refused(error)),
            Ok(Settled::Orphaned(reason)) => Err(CallError::Orphaned(reason)),
            // Every path that takes a waiter out of the table sends on it first, except the caller's own give-up,
            // after which nobody awaits it; a waiter dropped unanswered can only mean the connection is gone.
            Err(_closed) => Err(CallError::Orphaned(self.ended_reason())),
        }
    }

    /// Queues `notice` before `deadline`.
    pub(super) async fn notify(
        &self,
        notice: Notice,
        deadline: Instant,
    ) -> Result<(), NotifyError> {
        let line = rpc::notification(notice);
        match tokio::time::timeout_at(deadline, self.outgoing.send(Outgoing::Line(line))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(NotifyError::Orphaned(self.ended_reason())),
            Err(_) => Err(NotifyError::TimedOut),
        }
    }

    /// Gives call `id` up and queues the notice its state calls for.
    fn withdraw(&self, id: RequestId, why: GiveUp) {
        let notice = self.shared.link().give_up(id, why);
        if let Some(notice) = notice
            && self
                .outgoing
                .try_send(Outgoing::Line(rpc::notification(notice)))
                .is_err()
        {
            self.shared.unsent_cancels.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The writer is gone, so nothing more reaches the server: the link is closed (the server stopped reading),
    /// unless it died already, and the reason it died with is returned. The writer ends only after a shutdown or a
    /// broken input has closed the link, so this is the reason already there.
    fn ended_reason(&self) -> McpError {
        self.shared.close(McpError::Exited {
            server: self.shared.server.clone(),
            how: ServerExit::InputClosed,
            stderr: self.shared.stderr_tail(),
        })
    }

    /// The first step of ending the server the way MCP's stdio transport asks: close its input and wait for it to exit.
    /// From the start every call fails with [`McpError::Closed`]. Each of the two waits is bounded by `grace`: the
    /// close notice's room in the writer's queue (the queue holds 64 lines, so it is a wait only when the server has
    /// stopped reading its input with its queue full), then the server's end. That wait is over as soon as the server
    /// is gone, or its process has exited and something it started holds its output open: the reader waits for the
    /// process too from the moment the link closes, and says so when it sees that. How the server stood after them.
    ///
    /// # Cancel safety
    ///
    /// Dropped part way, the server may still be winding down; dropping the connection kills its group.
    pub(super) async fn close_input(&self, grace: Duration) -> AfterClose {
        // A link that died already keeps its reason; a shutdown only stops the process.
        self.shared.close(McpError::Closed {
            server: self.shared.server.clone(),
        });
        // A writer that is gone has already dropped the server's input.
        timeout(grace, self.outgoing.send(Outgoing::Close))
            .await
            .ok();
        // A wait that ran out leaves the link as it stands, and that reads as `Running`.
        timeout(grace, self.shared.until(Link::is_exited_or_gone))
            .await
            .ok();
        self.shared.after_close()
    }

    /// The rest of the end, for a server the first step left with something to end: terminate its group, wait `grace`
    /// again, then kill it. A third and last wait of at most `grace`; the kill is not waited for.
    ///
    /// # Cancel safety
    ///
    /// As [`close_input`](Self::close_input).
    pub(super) async fn end_group(&self, grace: Duration) {
        self.shared.terminate();
        if timeout(grace, self.shared.until_gone()).await.is_ok() {
            return;
        }
        self.shared.kill();
    }
}

/// A weak handle to one connection's process group, for panic-hook cleanup without extending [`Connection`]'s lifetime.
#[derive(Clone)]
pub(in crate::mcp) struct GroupKill(Weak<Shared>);

impl GroupKill {
    /// Sends `SIGKILL` to the server's process group if the connection is still alive.
    pub(in crate::mcp) fn kill(&self) {
        if let Some(shared) = self.0.upgrade() {
            shared.kill();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.kill();
    }
}

/// A call waiting for its outcome: given up or dropped, it is withdrawn through [`Link::give_up`], which decides
/// from the call's state alone. Once the call has its outcome it is out of the table and the withdrawal does nothing.
struct Pending<'a> {
    connection: &'a Connection,
    id: RequestId,
}

impl Pending<'_> {
    fn give_up(&self, halt: Halt) -> CallError {
        self.connection.withdraw(self.id, halt.reason());
        halt.error()
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.connection.withdraw(self.id, GiveUp::Dropped);
    }
}
