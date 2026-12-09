//! The response body the fake hands hyper: frames known in advance, ending clean, in an abort, or in silence.

use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};

use crate::held::Progress;
use crate::state::Tap;

/// The error that ends a cut reply: hyper drops the connection when a body yields it, so the client sees the HTTP body
/// end without its closing chunk.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Aborted;

impl fmt::Display for Aborted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the scripted reply was cut on purpose")
    }
}

impl std::error::Error for Aborted {}

/// The `Content-Length` of `bytes`. `usize` fits `u64` on every target the workspace builds for; where it does not, the
/// length is simply not declared and the body goes out chunked.
fn declared(bytes: &Bytes) -> Option<u64> {
    u64::try_from(bytes.len()).ok()
}

/// One frame of the body, and what it says of the answer.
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

/// How a body ends once its frames are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    /// The body is complete.
    Clean,
    /// Not ready yet, once, so that hyper flushes the frames it has buffered before the abort below. Without this the
    /// abort drops them and the client sees a connection closed before any byte of the reply.
    Flush,
    /// The body fails with [`Aborted`].
    Abort,
    /// Never ready: the connection stays open and silent until the client leaves or the server stops. Hyper writes
    /// what it has buffered when a body is not ready, so the frames before it are on the wire.
    Hold,
}

/// Data frames in order, then a clean end, an abort or silence.
///
/// A body dropped before it ended is a client that left (or a server that stopped): the connection drops the body of a
/// response whose reader hung up, and the drop is recorded ([`Tap::left`]).
#[derive(Debug)]
pub(crate) struct ScriptedBody {
    frames: VecDeque<Segment>,
    end: End,
    declared_len: Option<u64>,
    tap: Tap,
}

impl ScriptedBody {
    /// A body of known length sent in one frame (`Content-Length` is set).
    pub(crate) fn whole(bytes: Bytes, progress: Progress, tap: Tap) -> Self {
        let declared_len = declared(&bytes);
        Self {
            frames: VecDeque::from([Segment::new(bytes, progress)]),
            end: End::Clean,
            declared_len,
            tap,
        }
    }

    /// A body of unknown length sent as these frames (chunked), then closed cleanly.
    pub(crate) fn chunked(frames: Vec<Segment>, tap: Tap) -> Self {
        Self::chunked_to(frames, End::Clean, tap)
    }

    /// The first part of `bytes` under the `Content-Length` of all of it, then an abort. The half sent is all the body
    /// says of the answer, so it is not a finished one.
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

    /// The `Content-Length` of `bytes` and no byte of them: the head goes out and the body never comes.
    pub(crate) fn held_whole(bytes: &Bytes, tap: Tap) -> Self {
        Self {
            frames: VecDeque::new(),
            end: End::Hold,
            declared_len: declared(bytes),
            tap,
        }
    }

    /// These frames (chunked), then an abort with no closing chunk.
    pub(crate) fn chunked_then_abort(frames: Vec<Segment>, tap: Tap) -> Self {
        Self::chunked_to(frames, End::Flush, tap)
    }

    /// These frames (chunked), then silence.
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
    /// Whether everything this body was to send is sent. Hyper stops polling a body of a declared length once the
    /// length is written, so a body that is complete is not always polled to its `None`.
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
            // No waker is kept: only the connection closing wakes the task, and that drops this body.
            End::Hold => Poll::Pending,
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.declared_len
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}
