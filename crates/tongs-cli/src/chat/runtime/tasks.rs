//! The loop's task set, in a module of its own so that the loop reaches the set only through what it offers: no way
//! to abort a task.

use tokio::task::{JoinError, JoinSet};

use super::Done;

/// The loop's tasks: a run, a move, the tree read, the list's read, an opening. It offers no way to abort a task, so
/// nothing the loop does cuts one short: a run and a move are given up by their own grace, the rest end by themselves.
/// Dropped at the loop's end, the set aborts what is left.
pub(super) struct Tasks(JoinSet<Done>);

impl Tasks {
    /// An empty set.
    pub(super) fn new() -> Self {
        Self(JoinSet::new())
    }

    /// Runs `task` beside the loop.
    pub(super) fn spawn(&mut self, task: impl Future<Output = Done> + Send + 'static) {
        drop(self.0.spawn(task));
    }

    /// Runs `task` on the blocking pool.
    pub(super) fn spawn_blocking(&mut self, task: impl FnOnce() -> Done + Send + 'static) {
        drop(self.0.spawn_blocking(task));
    }

    /// The next task's end; `None` when none is in the set.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe, as [`JoinSet::join_next`]: a task that ends while this is not awaited is kept for the next call.
    pub(super) async fn join_next(&mut self) -> Option<Result<Done, JoinError>> {
        self.0.join_next().await
    }

    /// The first task that already ended in a panic, its end taken from the set; the ends of the other tasks that
    /// already ended are dropped with it. Does not wait: a task that is still running is not looked at. `None` when
    /// none has panicked.
    pub(super) fn panicked(&mut self) -> Option<JoinError> {
        while let Some(ended) = self.0.try_join_next() {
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
        self.0.is_empty()
    }
}
