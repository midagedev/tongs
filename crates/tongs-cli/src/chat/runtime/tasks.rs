//! The loop's task set, in a module of its own so that the loop reaches the set only through what it offers: no way
//! to abort a task.

use std::pin::Pin;
use std::time::Duration;

use tokio::select;
use tokio::sync::oneshot;
use tokio::task::{JoinError, JoinSet};
use tokio::time::timeout;
use tongs_core::store::StoreError;

use super::Done;
use crate::chat::composing::left_out;
use crate::printed::inert;

/// What a history write came to: how many prompts were over the bound and not written, or why it failed.
pub(super) type Written = Result<usize, StoreError>;

/// The loop's tasks: a run, a move, the tree read, the list's read, an opening, the files' walk, the history's read and
/// writes. It offers no way to abort a task, so nothing the loop does cuts one short: a run and a move are given up by
/// their own grace, the rest end by themselves. Dropped at the loop's end, the sets abort what is left.
///
/// The history writes are a set of their own: the loop reads their ends as it reads every task's, and at the chat's end
/// the ones the loop did not read are the ones the chat says it could not keep ([`Tasks::writes_done`]).
pub(super) struct Tasks {
    set: JoinSet<Done>,
    writes: JoinSet<Written>,
    /// The end of the last history write spawned: the next write waits for it, so the writes reach the file in the order
    /// they were asked.
    last_write: Option<oneshot::Receiver<()>>,
}

/// How the history writes the loop had not read at the chat's end came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Flushed {
    /// Every write ended well and kept every prompt of it, or none was out.
    Saved,
    /// A write left a prompt out of the history file after the loop ended, by failing or by the prompt being over the
    /// bound: the reason of the first that did.
    Failed(String),
    /// The wait for the writes ran out ([`Tasks::writes_done`]): a write is still out, and ends with the process.
    Expired,
    /// A write left a prompt out (its reason), and the wait ran out as well.
    FailedThenExpired(String),
}

impl Flushed {
    /// The one line the chat says on stderr once the terminal is given back, when a prompt of this chat may be missing
    /// from the history file; `None` when every prompt was kept. `waited` is how long the end waited for the writes.
    /// The line never changes the chat's exit.
    pub(crate) fn line(&self, waited: Duration) -> Option<String> {
        let expired = format!(
            "a write was still out after {} s and ends with the process",
            waited.as_secs()
        );
        match self {
            Flushed::Saved => None,
            Flushed::Failed(reason) => Some(format!("history_not_saved: {}", inert(reason))),
            Flushed::Expired => Some(format!("history_not_saved: {expired}")),
            Flushed::FailedThenExpired(reason) => {
                Some(format!("history_not_saved: {}; {expired}", inert(reason)))
            }
        }
    }
}

impl Tasks {
    /// An empty set.
    pub(super) fn new() -> Self {
        Self {
            set: JoinSet::new(),
            writes: JoinSet::new(),
            last_write: None,
        }
    }

    /// Runs `task` beside the loop.
    pub(super) fn spawn(&mut self, task: impl Future<Output = Done> + Send + 'static) {
        self.spawn_boxed(Box::pin(task));
    }

    #[inline(never)]
    fn spawn_boxed(&mut self, task: Pin<Box<dyn Future<Output = Done> + Send + 'static>>) {
        drop(self.set.spawn(task));
    }

    /// Runs `task` on the blocking pool.
    pub(super) fn spawn_blocking(&mut self, task: impl FnOnce() -> Done + Send + 'static) {
        self.spawn_blocking_boxed(Box::new(task));
    }

    #[inline(never)]
    fn spawn_blocking_boxed(&mut self, task: Box<dyn FnOnce() -> Done + Send + 'static>) {
        drop(self.set.spawn_blocking(task));
    }

    /// Runs the history write `write` beside the loop, once the write spawned before it has ended: the writes reach the
    /// file in the order they were asked, whichever thread each task is given.
    pub(super) fn spawn_write(&mut self, write: impl Future<Output = Written> + Send + 'static) {
        self.spawn_write_boxed(Box::pin(write));
    }

    #[inline(never)]
    fn spawn_write_boxed(
        &mut self,
        write: Pin<Box<dyn Future<Output = Written> + Send + 'static>>,
    ) {
        let before = self.last_write.take();
        let (ended, after) = oneshot::channel();
        self.last_write = Some(after);
        drop(self.writes.spawn(async move {
            if let Some(before) = before {
                // R4 reason: a write that was dropped sends nothing, and then there is no order left to wait for.
                before.await.ok();
            }
            let done = write.await;
            // R4 reason: the receiver is kept by the set until the next write is spawned, or dropped with it.
            ended.send(()).ok();
            done
        }));
    }

    /// Waits for the history writes the loop has not read the end of, which end in the order they were asked, for at most
    /// `within` for all of them: how each came to ([`Flushed`]). A write still out when the wait runs out is left to the
    /// set's drop. A write whose task failed inside (a panic, whose message the panic hook has printed) is a failed write.
    /// A write that left a prompt out for its length is one too: the loop says so in a row when it reads that end, and
    /// this says it when the loop never did.
    pub(super) async fn writes_done(&mut self, within: Duration) -> Flushed {
        let mut failed: Option<String> = None;
        let drained = timeout(within, async {
            while let Some(ended) = self.writes.join_next().await {
                let reason = match ended {
                    Ok(Ok(0)) => continue,
                    Ok(Ok(too_long)) => left_out(too_long),
                    Ok(Err(error)) => error.to_string(),
                    Err(crashed) => format!("a write's task failed: {crashed}"),
                };
                if failed.is_none() {
                    failed = Some(reason);
                }
            }
        })
        .await;
        match (failed, drained.is_err()) {
            (None, false) => Flushed::Saved,
            (Some(reason), false) => Flushed::Failed(reason),
            (None, true) => Flushed::Expired,
            (Some(reason), true) => Flushed::FailedThenExpired(reason),
        }
    }

    /// The next task's end; `None` when none is in the set.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe, as [`JoinSet::join_next`]: a task that ends while this is not awaited is kept for the next call.
    pub(super) async fn join_next(&mut self) -> Option<Result<Done, JoinError>> {
        select! {
            biased;
            ended = self.set.join_next(), if !self.set.is_empty() => ended,
            ended = self.writes.join_next(), if !self.writes.is_empty() => {
                ended.map(|joined| joined.map(Done::Remembered))
            },
            else => None,
        }
    }

    /// The first task that already ended in a panic, its end taken from the set; the ends of the other tasks that
    /// already ended are dropped with it. Does not wait: a task that is still running is not looked at. `None` when
    /// none has panicked. The history writes are not looked at: [`Tasks::writes_done`] reads their ends.
    pub(super) fn panicked(&mut self) -> Option<JoinError> {
        while let Some(ended) = self.set.try_join_next() {
            if let Err(error) = ended
                && error.is_panic()
            {
                return Some(error);
            }
        }
        None
    }

    /// Whether no task is in the set.
    pub(super) fn is_empty(&self) -> bool {
        self.set.is_empty() && self.writes.is_empty()
    }
}
