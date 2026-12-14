mod link;
mod pipes;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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

// PIN(2026-12-10): design value; a tool result is cut to its output cap after it arrives, and 16 MiB still holds a
// result with a few images in base64.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

// PIN(2026-12-10): design value; requests are small and the writer only waits on the server's pipe.
const QUEUE: usize = 64;

// PIN(2026-12-10): design value; the last lines of a crash, short enough to print.
const STDERR_TAIL: usize = 1024;

// PIN(2026-12-10): design value; a process that closed its output is exiting, and its stderr closes with it.
const EXIT_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::mcp) enum AfterClose {
    Gone,
    Exited,
    Running,
}

enum Outgoing {
    Line(Vec<u8>),
    Close,
}

#[derive(Debug)]
pub(in crate::mcp) enum CallError {
    Cancelled,
    TimedOut,
    Orphaned(McpError),
    Refused(RpcError),
}

#[derive(Debug)]
pub(super) enum NotifyError {
    TimedOut,
    Orphaned(McpError),
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerState {
    Live,
    Dead(McpError),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct McpStats {
    pub list_changed: u64,
    pub late_replies: u64,
    pub unsent_cancels: u64,
    pub unsent_answers: u64,
}

struct Shared {
    server: ServerName,
    ids: IdSource,
    link: Mutex<Link>,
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

    fn close(&self, reason: McpError) -> McpError {
        let closed = self.link().close(reason);
        self.count_late(closed.late);
        self.moved.notify_waiters();
        closed.reason
    }

    fn exited(&self) {
        self.link().exited();
        self.moved.notify_waiters();
    }

    fn gone(&self, reason: McpError) {
        let late = self.link().gone(reason);
        self.count_late(late);
        self.moved.notify_waiters();
    }

    fn reply(&self, id: RequestId, settled: Settled) -> Result<(), String> {
        let delivery = self.link().reply(id, settled)?;
        match delivery {
            Delivery::Delivered => {}
            Delivery::Late => self.count_late(1),
        }
        Ok(())
    }

    async fn until(&self, standing: fn(&Link) -> bool) {
        loop {
            let moved = self.moved.notified();
            tokio::pin!(moved);
            moved.as_mut().enable();
            if standing(&self.link()) {
                return;
            }
            moved.await;
        }
    }

    async fn until_gone(&self) {
        self.until(Link::is_gone).await;
    }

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

    fn leader_waited_for(&self) {
        self.group
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .leader_waited_for();
    }
}

struct Task(JoinHandle<()>);

impl Task {
    fn spawn(work: impl Future<Output = ()> + Send + 'static) -> Self {
        Self::spawn_boxed(Box::pin(work))
    }

    #[inline(never)]
    fn spawn_boxed(work: std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'static>>) -> Self {
        Self(tokio::spawn(work))
    }

    async fn finish_within(&mut self, limit: Duration) {
        // WHY: a task that does not finish in time is aborted by the drop; a panicked one has nothing more to give.
        timeout(limit, &mut self.0).await.ok();
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct Connection {
    shared: Arc<Shared>,
    outgoing: mpsc::Sender<Outgoing>,
    _reader: Task,
    _writer: Task,
}

impl Connection {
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

    pub(super) fn server(&self) -> &ServerName {
        &self.shared.server
    }

    pub(super) fn state(&self) -> ServerState {
        self.shared.link().state()
    }

    pub(super) fn stderr_tail(&self) -> String {
        self.shared.stderr_tail()
    }

    pub(super) fn stats(&self) -> McpStats {
        let shared = &self.shared;
        McpStats {
            list_changed: shared.list_changed.load(Ordering::Relaxed),
            late_replies: shared.late_replies.load(Ordering::Relaxed),
            unsent_cancels: shared.unsent_cancels.load(Ordering::Relaxed),
            unsent_answers: shared.unsent_answers.load(Ordering::Relaxed),
        }
    }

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
            Err(_closed) => Err(CallError::Orphaned(self.ended_reason())),
        }
    }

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

    fn ended_reason(&self) -> McpError {
        self.shared.close(McpError::Exited {
            server: self.shared.server.clone(),
            how: ServerExit::InputClosed,
            stderr: self.shared.stderr_tail(),
        })
    }

    pub(super) async fn close_input(&self, grace: Duration) -> AfterClose {
        self.shared.close(McpError::Closed {
            server: self.shared.server.clone(),
        });
        // WHY: a writer that is gone has already dropped the server's input.
        timeout(grace, self.outgoing.send(Outgoing::Close))
            .await
            .ok();
        // WHY: a wait that ran out leaves the link as it stands, and that reads as `Running`.
        timeout(grace, self.shared.until(Link::is_exited_or_gone))
            .await
            .ok();
        self.shared.after_close()
    }

    pub(super) async fn end_group(&self, grace: Duration) {
        self.shared.terminate();
        if timeout(grace, self.shared.until_gone()).await.is_ok() {
            return;
        }
        self.shared.kill();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.kill();
    }
}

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
