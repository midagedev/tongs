//! The run's grace, driven by channels: each test decides which future is ready and polls once, so no test waits a
//! length of time and none depends on the scheduler.

use std::future::{pending, ready};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::select;
use tokio::sync::oneshot;
use tongs_core::run::{RunEnd, RunError, Stop};

use super::{given_up, graced};
use crate::chat::controller::Finish;
use crate::chat::tests::fixtures::run_end;

/// What `future` gives when it is polled once now; `None` while it is pending.
async fn now<F: Future>(future: F) -> Option<F::Output> {
    let future = pin!(future);
    select! {
        biased;
        out = future => Some(out),
        () = ready(()) => None,
    }
}

/// A run that has returned.
fn returned() -> impl Future<Output = Result<RunEnd, RunError>> {
    ready(Ok(run_end(Stop::EndTurn)))
}

/// A run that never returns.
fn stuck() -> impl Future<Output = Result<RunEnd, RunError>> {
    pending()
}

#[tokio::test]
async fn a_run_that_returns_before_it_is_given_up_returns_its_end() {
    let finish = now(graced(returned(), pending())).await;
    assert!(
        matches!(finish, Some(Finish::Returned(Ok(_)))),
        "{finish:?}"
    );
}

#[tokio::test]
async fn a_run_given_up_before_it_returns_is_dropped() {
    let finish = now(graced(stuck(), ready(()))).await;
    assert!(matches!(finish, Some(Finish::Dropped)), "{finish:?}");
}

#[tokio::test]
async fn a_run_that_returns_as_it_is_given_up_returns_its_end() {
    let finish = now(graced(returned(), ready(()))).await;
    assert!(
        matches!(finish, Some(Finish::Returned(Ok(_)))),
        "the run's end wins the tie by rule: {finish:?}"
    );
}

#[tokio::test]
async fn a_run_neither_returned_nor_given_up_goes_on() {
    let finish = now(graced(stuck(), pending())).await;
    assert!(finish.is_none(), "{finish:?}");
}

#[tokio::test]
async fn the_grace_is_not_built_before_the_token_fires() {
    let built = Arc::new(AtomicBool::new(false));
    let (_fire, fired) = oneshot::channel::<()>();
    let (end, ended) = oneshot::channel::<()>();
    end.send(()).unwrap();
    let mut giving_up = Box::pin(given_up(
        async move {
            drop(fired.await);
        },
        {
            let built = Arc::clone(&built);
            move || {
                built.store(true, Ordering::SeqCst);
                async move { drop(ended.await) }
            }
        },
    ));
    assert!(
        now(&mut giving_up).await.is_none(),
        "not given up before the fire, however long the grace has been ready"
    );
    assert!(!built.load(Ordering::SeqCst), "and its grace is not built");
}

#[tokio::test]
async fn once_the_token_fired_the_run_is_given_up_when_its_grace_ends_and_not_before() {
    let built = Arc::new(AtomicBool::new(false));
    let (fire, fired) = oneshot::channel::<()>();
    let (end, ended) = oneshot::channel::<()>();
    let mut giving_up = Box::pin(given_up(
        async move {
            drop(fired.await);
        },
        {
            let built = Arc::clone(&built);
            move || {
                built.store(true, Ordering::SeqCst);
                async move { drop(ended.await) }
            }
        },
    ));
    fire.send(()).unwrap();
    assert!(
        now(&mut giving_up).await.is_none(),
        "the grace runs from the fire"
    );
    assert!(built.load(Ordering::SeqCst), "built at the fire");
    end.send(()).unwrap();
    assert!(now(&mut giving_up).await.is_some(), "given up at its end");
}
