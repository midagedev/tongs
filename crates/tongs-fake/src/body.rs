use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};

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
    tap: Tap,
}

impl ScriptedBody {
    pub(crate) fn whole(bytes: Bytes, progress: Progress, tap: Tap) -> Self {
        let declared_len = declared(&bytes);
        Self {
            frames: VecDeque::from([Segment::new(bytes, progress)]),
            end: End::Clean,
            declared_len,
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
            tap,
        }
    }

    pub(crate) fn held_whole(bytes: &Bytes, tap: Tap) -> Self {
        Self {
            frames: VecDeque::new(),
            end: End::Hold,
            declared_len: declared(bytes),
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
        if let Some(piece) = self.frames.pop_front() {
            self.tap.sent(&piece.bytes, piece.progress);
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
