use tokio::select;
use tokio::time::sleep;
use tongs_core::engine::CancellationToken;

use super::QUIT_GRACE;
use crate::chat::controller::Finish;

#[derive(Debug)]
pub(super) struct Graced<T>(Finish<T>);

impl<T> Graced<T> {
    pub(super) fn into_finish(self) -> Finish<T> {
        self.0
    }
}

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

async fn graced<T>(work: impl Future<Output = T>, given_up: impl Future<Output = ()>) -> Finish<T> {
    select! {
        biased;
        result = work => Finish::Returned(result),
        () = given_up => Finish::Dropped,
    }
}

async fn given_up<F: Future<Output = ()>>(
    fired: impl Future<Output = ()>,
    grace: impl FnOnce() -> F,
) {
    fired.await;
    grace().await;
}

#[cfg(test)]
mod tests;
