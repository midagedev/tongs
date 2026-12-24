use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use tokio::time::{Sleep, sleep};

use crate::held::Progress;
use crate::state::Tap;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Aborted;

impl fmt::Display for Aborted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the scripted reply was cut on purpose")
    }
}

impl std::error::Error for Aborted {}

fn declared(bytes: &Bytes) -> Option<u64> {
    u64::try_from(bytes.len()).ok()
}

#[derive(Debug, Clone)]
pub(crate) struct Segment {
    pub(crate) bytes: Bytes,
    pub(crate) progress: Progress,
}

impl Segment {
    pub(crate) fn new(bytes: Bytes, progress: Progress) -> Self {
        Self { bytes, progress }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Clean,
    Flush,
    Abort,
    Hold,
}

#[derive(Debug)]
pub(crate) struct ScriptedBody {
    frames: VecDeque<Segment>,
    end: End,
    declared_len: Option<u64>,
    between_deltas: Option<Duration>,
    wait: Option<Pin<Box<Sleep>>>,
    tap: Tap,
}

impl ScriptedBody {
    pub(crate) fn paced(mut self, between_deltas: Duration) -> Self {
        self.between_deltas = (!between_deltas.is_zero()).then_some(between_deltas);
        self
    }

    pub(crate) fn whole(bytes: Bytes, progress: Progress, tap: Tap) -> Self {
        let declared_len = declared(&bytes);
        Self {
            frames: VecDeque::from([Segment::new(bytes, progress)]),
            end: End::Clean,
            declared_len,
            between_deltas: None,
            wait: None,
            tap,
        }
    }

    pub(crate) fn chunked(frames: Vec<Segment>, tap: Tap) -> Self {
        Self::chunked_to(frames, End::Clean, tap)
    }

    pub(crate) fn cut_whole(bytes: &Bytes, tap: Tap) -> Self {
        let declared_len = declared(bytes);
        let kept = bytes.slice(..bytes.len() / 2);
        Self {
            frames: VecDeque::from([Segment::new(kept, Progress::Nothing)]),
            end: End::Flush,
            declared_len,
            between_deltas: None,
            wait: None,
            tap,
        }
    }

    pub(crate) fn held_whole(bytes: &Bytes, tap: Tap) -> Self {
        Self {
            frames: VecDeque::new(),
            end: End::Hold,
            declared_len: declared(bytes),
            between_deltas: None,
            wait: None,
            tap,
        }
    }

    pub(crate) fn chunked_then_abort(frames: Vec<Segment>, tap: Tap) -> Self {
        Self::chunked_to(frames, End::Flush, tap)
    }

    pub(crate) fn chunked_then_hold(frames: Vec<Segment>, tap: Tap) -> Self {
        Self::chunked_to(frames, End::Hold, tap)
    }

    fn chunked_to(frames: Vec<Segment>, end: End, tap: Tap) -> Self {
        Self {
            frames: frames.into(),
            end,
            declared_len: None,
            between_deltas: None,
            wait: None,
            tap,
        }
    }
}

impl ScriptedBody {
    fn finished(&self) -> bool {
        self.frames.is_empty() && self.end == End::Clean
    }
}

impl Drop for ScriptedBody {
    fn drop(&mut self) {
        if !self.finished() {
            self.tap.left();
        }
    }
}

impl Body for ScriptedBody {
    type Data = Bytes;
    type Error = Aborted;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Aborted>>> {
        if let Some(wait) = self.wait.as_mut() {
            ready!(wait.as_mut().poll(cx));
            self.wait = None;
        }
        if let Some(piece) = self.frames.pop_front() {
            self.tap.sent(&piece.bytes, piece.progress);
            if let Some(gap) = self.between_deltas
                && piece.progress == Progress::Delta
                && self
                    .frames
                    .front()
                    .is_some_and(|next| next.progress == Progress::Delta)
            {
                self.wait = Some(Box::pin(sleep(gap)));
            }
            return Poll::Ready(Some(Ok(Frame::data(piece.bytes))));
        }
        match self.end {
            End::Clean => Poll::Ready(None),
            End::Flush => {
                self.end = End::Abort;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            End::Abort => {
                self.end = End::Clean;
                Poll::Ready(Some(Err(Aborted)))
            }
            End::Hold => Poll::Pending,
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.declared_len
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use http_body_util::BodyExt as _;
    use tokio::time::Instant;

    use super::*;
    use crate::config::{Config, Profile};
    use crate::state::{Departure, Shared};

    const GAP: Duration = Duration::from_millis(40);

    fn tap() -> Tap {
        let shared = Arc::new(Shared::new(Config::of(Profile::Plain), VecDeque::new()));
        Tap::new(shared, 0, 0, Departure::default())
    }

    fn stream() -> Vec<Segment> {
        [
            Progress::Nothing,
            Progress::Delta,
            Progress::Delta,
            Progress::Delta,
            Progress::Finished,
            Progress::Nothing,
        ]
        .into_iter()
        .map(|progress| Segment::new(Bytes::from_static(b"x"), progress))
        .collect()
    }

    async fn arrivals(mut body: ScriptedBody, frames: usize) -> Vec<Duration> {
        let start = Instant::now();
        let mut at = Vec::new();
        for _ in 0..frames {
            let frame = body.frame().await;
            assert!(
                matches!(frame, Some(Ok(_))),
                "frame {} of {frames} is data, got {frame:?}",
                at.len() + 1
            );
            at.push(start.elapsed());
        }
        at
    }

    #[tokio::test(start_paused = true)]
    async fn a_paced_stream_waits_between_two_deltas_and_nowhere_else() {
        let body = ScriptedBody::chunked(stream(), tap()).paced(GAP);
        assert_eq!(
            arrivals(body, 6).await,
            [
                Duration::ZERO,
                Duration::ZERO,
                GAP,
                GAP * 2,
                GAP * 2,
                GAP * 2
            ],
            "the role and the first delta leave at once, each later delta one gap after the one before, and the \
             finish and the events after it with the last delta"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_with_no_pace_or_a_zero_one_never_waits() {
        for body in [
            ScriptedBody::chunked(stream(), tap()),
            ScriptedBody::chunked(stream(), tap()).paced(Duration::ZERO),
        ] {
            assert_eq!(
                arrivals(body, 6).await,
                [Duration::ZERO; 6],
                "every frame is ready on the first poll, as before pacing existed"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_paced_stream_that_is_cut_is_cut_with_its_last_delta() {
        let mut body = ScriptedBody::chunked_then_abort(stream(), tap()).paced(GAP);
        let start = Instant::now();
        for _ in 0..6 {
            assert!(
                matches!(body.frame().await, Some(Ok(_))),
                "the frames before the cut are data"
            );
        }
        assert!(
            matches!(body.frame().await, Some(Err(Aborted))),
            "then the body aborts"
        );
        assert_eq!(
            start.elapsed(),
            GAP * 2,
            "the cut adds no wait of its own to the two gaps between three deltas"
        );
    }
}
