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

pub(super) type Written = Result<usize, StoreError>;

pub(super) struct Tasks {
    set: JoinSet<Done>,
    writes: JoinSet<Written>,
    last_write: Option<oneshot::Receiver<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Flushed {
    Saved,
    Failed(String),
    Expired,
    FailedThenExpired(String),
}

impl Flushed {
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
    pub(super) fn new() -> Self {
        Self {
            set: JoinSet::new(),
            writes: JoinSet::new(),
            last_write: None,
        }
    }

    pub(super) fn spawn(&mut self, task: impl Future<Output = Done> + Send + 'static) {
        self.spawn_boxed(Box::pin(task));
    }

    #[inline(never)]
    fn spawn_boxed(&mut self, task: Pin<Box<dyn Future<Output = Done> + Send + 'static>>) {
        drop(self.set.spawn(task));
    }

    pub(super) fn spawn_blocking(&mut self, task: impl FnOnce() -> Done + Send + 'static) {
        self.spawn_blocking_boxed(Box::new(task));
    }

    #[inline(never)]
    fn spawn_blocking_boxed(&mut self, task: Box<dyn FnOnce() -> Done + Send + 'static>) {
        drop(self.set.spawn_blocking(task));
    }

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
                // WHY: a write that was dropped sends nothing, and then there is no order left to wait for.
                before.await.ok();
            }
            let done = write.await;
            // WHY: the receiver is kept by the set until the next write is spawned, or dropped with it.
            ended.send(()).ok();
            done
        }));
    }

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

    pub(super) fn is_empty(&self) -> bool {
        self.set.is_empty() && self.writes.is_empty()
    }
}
