//! The grace of a run and of a move, in a module of its own so that the loop holds a run's or a move's end only as
//! this module made it: a [`Graced`] is built here alone, by [`with_grace`], so a task that runs a run or a move
//! without its grace does not compile.

use tokio::select;
use tokio::time::sleep;
use tongs_core::engine::CancellationToken;

use super::QUIT_GRACE;
use crate::chat::controller::Finish;

/// The end of a run or a move that had its grace: what it returned, or that it was dropped at the end of its grace.
/// Its field is private, so only [`with_grace`] makes one.
#[derive(Debug)]
pub(super) struct Graced<T>(Finish<T>);

impl<T> Graced<T> {
    /// The end, as the controller reads it.
    pub(super) fn into_finish(self) -> Finish<T> {
        self.0
    }
}

/// The run or the move `work` whose token is `fired`, given [`QUIT_GRACE`] once the token fires (a run's stop or
/// quit, a move's quit).
pub(super) async fn with_grace<T>(
    work: impl Future<Output = T>,
    fired: CancellationToken,
) -> Graced<T> {
    Graced(
        graced(
            work,
            given_up(fired.cancelled_owned(), || sleep(QUIT_GRACE)),
        )
        .await,
    )
}

/// The run or the move `work`: its result, or [`Finish::Dropped`] once `given_up` resolves first ([`given_up`]: its
/// grace after its token fired is over). When both are ready at once the work's end wins: what it returned is kept.
///
/// # Cancel safety
///
/// Dropped, the work's future is dropped with it, as at the end of its grace: the next open repairs the journal.
async fn graced<T>(work: impl Future<Output = T>, given_up: impl Future<Output = ()>) -> Finish<T> {
    select! {
        biased;
        result = work => Finish::Returned(result),
        () = given_up => Finish::Dropped,
    }
}

/// Resolves once `fired` has (the run's token fired) and then the grace `grace` builds at that moment has: the grace
/// is built only after the fire, so it starts there and nothing else the loop sees moves it.
async fn given_up<F: Future<Output = ()>>(
    fired: impl Future<Output = ()>,
    grace: impl FnOnce() -> F,
) {
    fired.await;
    grace().await;
}

#[cfg(test)]
mod tests;
