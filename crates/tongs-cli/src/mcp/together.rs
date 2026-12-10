//! Futures run at the same time on the task that awaits them, their answers in the order they were given.

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

/// Awaits every future of `futures` together and returns their outputs in the order of the futures, whatever order they
/// finished in (R42: what the answer is does not depend on which finished first). Nothing is spawned: the futures are
/// polled by the task that awaits this, so dropping it drops them all, and a start dropped part way is a start whose
/// servers are ended.
pub(super) async fn together<T, F>(futures: Vec<F>) -> Vec<T>
where
    F: Future<Output = T>,
{
    let mut running: Vec<Option<Pin<Box<F>>>> = futures
        .into_iter()
        .map(|future| Some(Box::pin(future)))
        .collect();
    let mut done: Vec<Option<T>> = running.iter().map(|_| None).collect();
    poll_fn(|cx| {
        for (slot, answer) in running.iter_mut().zip(done.iter_mut()) {
            let Some(future) = slot else { continue };
            if let Poll::Ready(output) = future.as_mut().poll(cx) {
                *answer = Some(output);
                *slot = None;
            }
        }
        if running.iter().all(Option::is_none) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    // Every future finished, so every slot holds its answer; a slot that does not is dropped, not guessed.
    done.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    use super::together;

    /// A future that is ready only after it has been polled `polls` times.
    struct After {
        polls: u32,
        seen: u32,
    }

    impl Future for After {
        type Output = u32;

        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
            self.seen += 1;
            if self.seen > self.polls {
                Poll::Ready(self.polls)
            } else {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    fn block<T>(future: impl Future<Output = T>) -> T {
        let mut future = Box::pin(future);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return output;
            }
        }
    }

    #[test]
    fn answers_come_in_the_order_given_not_the_order_finished() {
        let answers = block(together(vec![
            After { polls: 5, seen: 0 },
            After { polls: 0, seen: 0 },
            After { polls: 2, seen: 0 },
        ]));
        assert_eq!(
            answers,
            [5, 0, 2],
            "the slowest first in the list is still first in the answers"
        );
    }

    #[test]
    fn every_future_is_polled_before_the_first_is_waited_for() {
        let order = Rc::new(RefCell::new(Vec::new()));
        let one = |name: &'static str, polls: u32| {
            let order = Rc::clone(&order);
            async move {
                After { polls, seen: 0 }.await;
                order.borrow_mut().push(name);
            }
        };
        block(together(vec![
            Box::pin(one("slow", 3)) as Pin<Box<dyn Future<Output = ()>>>,
            Box::pin(one("fast", 0)),
        ]));
        assert_eq!(
            *order.borrow(),
            ["fast", "slow"],
            "the second future finished while the first was still waiting: they ran at the same time"
        );
    }
}
