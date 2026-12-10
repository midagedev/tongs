//! The grace of a run and of a move, driven by channels: each test decides which future is ready and waits for that,
//! so no test waits a length of time and none depends on the scheduler.

use std::future::{pending, ready};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::select;
use tokio::sync::oneshot;
use tongs_core::engine::CancellationToken;
use tongs_core::ids::SessionId;
use tongs_core::run::{RunEnd, RunError, SessionError, Stop};

use super::super::{Done, Tasks};
use super::{Graced, given_up, graced};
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

/// A task of the loop's set that ends with `done` once `go` is sent.
fn lands(set: &mut Tasks, done: Done) -> oneshot::Sender<()> {
    let (go, gone) = oneshot::channel::<()>();
    set.spawn(async move {
        drop(gone.await);
        done
    });
    go
}

fn busy() -> SessionError {
    SessionError::Busy {
        session: SessionId::from_bytes([1; 16]),
    }
}

#[tokio::test]
async fn a_run_given_up_after_its_grace_ends_its_own_task_and_the_list_read_and_opening_still_land()
{
    let mut tasks = Tasks::new();
    let cancel = CancellationToken::new();
    let (end, ended) = oneshot::channel::<()>();
    let fired = cancel.clone();
    // The run's task as the runtime spawns it, with its grace a channel instead of a sleep.
    tasks.spawn(async move {
        let grace = move || async move { drop(ended.await) };
        Done::Run(Graced(
            graced(stuck(), given_up(fired.cancelled_owned(), grace)).await,
        ))
    });
    let list = lands(&mut tasks, Done::Listed(Err(busy())));
    let read = lands(&mut tasks, Done::Refresh(Err(busy())));
    let open = lands(&mut tasks, Done::Opened(Err(busy())));
    cancel.cancel();
    end.send(()).unwrap();
    assert!(
        matches!(
            tasks.join_next().await,
            Some(Ok(Done::Run(Graced(Finish::Dropped))))
        ),
        "the run is given up at the end of its grace, by its own task"
    );
    for go in [list, read, open] {
        go.send(()).unwrap();
    }
    let mut landed = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        landed.push(joined.expect("no task of the set is aborted"));
    }
    assert!(
        matches!(
            landed.as_slice(),
            [
                Done::Listed(Err(_)),
                Done::Refresh(Err(_)),
                Done::Opened(Err(_))
            ] | [
                Done::Listed(Err(_)),
                Done::Opened(Err(_)),
                Done::Refresh(Err(_))
            ] | [
                Done::Refresh(Err(_)),
                Done::Listed(Err(_)),
                Done::Opened(Err(_))
            ] | [
                Done::Refresh(Err(_)),
                Done::Opened(Err(_)),
                Done::Listed(Err(_))
            ] | [
                Done::Opened(Err(_)),
                Done::Listed(Err(_)),
                Done::Refresh(Err(_))
            ] | [
                Done::Opened(Err(_)),
                Done::Refresh(Err(_)),
                Done::Listed(Err(_))
            ]
        ),
        "the list's read, the tree's and the opening land after it, each once"
    );
}

#[tokio::test]
async fn a_move_out_when_the_chat_is_quit_returns_within_its_grace_or_is_dropped_at_its_end_by_its_own_task()
 {
    for returns in [false, true] {
        let mut tasks = Tasks::new();
        let leave = CancellationToken::new();
        let (end, ended) = oneshot::channel::<()>();
        let (back, came_back) = oneshot::channel::<()>();
        let fired = leave.clone();
        // The move's task as the runtime spawns it, with its grace a channel instead of a sleep.
        tasks.spawn(async move {
            let grace = move || async move { drop(ended.await) };
            let moved = async move {
                drop(came_back.await);
                Ok::<(), SessionError>(())
            };
            Done::Move(Graced(
                graced(moved, given_up(fired.cancelled_owned(), grace)).await,
            ))
        });
        leave.cancel();
        if returns {
            back.send(()).unwrap();
            assert!(
                matches!(
                    tasks.join_next().await,
                    Some(Ok(Done::Move(Graced(Finish::Returned(Ok(()))))))
                ),
                "the move that returns within its grace is waited for"
            );
        } else {
            end.send(()).unwrap();
            assert!(
                matches!(
                    tasks.join_next().await,
                    Some(Ok(Done::Move(Graced(Finish::Dropped))))
                ),
                "the move still out at the end of its grace is dropped by its own task"
            );
        }
        assert!(
            tasks.is_empty(),
            "and its task is gone (returns: {returns})"
        );
    }
}
