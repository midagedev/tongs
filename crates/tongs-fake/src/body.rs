//! The response body the fake hands hyper: frames known in advance, optionally ending in an abort.

use std::collections::VecDeque;
use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};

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
}

/// Data frames in order, then either a clean end or [`Aborted`].
#[derive(Debug)]
pub(crate) struct ScriptedBody {
    frames: VecDeque<Bytes>,
    end: End,
    declared_len: Option<u64>,
}

impl ScriptedBody {
    /// A body of known length sent in one frame (`Content-Length` is set).
    pub(crate) fn whole(bytes: Bytes) -> Self {
        let declared_len = declared(&bytes);
        Self {
            frames: VecDeque::from([bytes]),
            end: End::Clean,
            declared_len,
        }
    }

    /// A body of unknown length sent as these frames (chunked), then closed cleanly.
    pub(crate) fn chunked(frames: Vec<Bytes>) -> Self {
        Self {
            frames: frames.into(),
            end: End::Clean,
            declared_len: None,
        }
    }

    /// The first part of `bytes` under the `Content-Length` of all of it, then an abort.
    pub(crate) fn cut_whole(bytes: &Bytes) -> Self {
        let declared_len = declared(bytes);
        let kept = bytes.slice(..bytes.len() / 2);
        Self {
            frames: VecDeque::from([kept]),
            end: End::Flush,
            declared_len,
        }
    }

    /// These frames (chunked), then an abort with no closing chunk.
    pub(crate) fn chunked_then_abort(frames: Vec<Bytes>) -> Self {
        Self {
            frames: frames.into(),
            end: End::Flush,
            declared_len: None,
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
        if let Some(frame) = self.frames.pop_front() {
            return Poll::Ready(Some(Ok(Frame::data(frame))));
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
        }
    }

    fn size_hint(&self) -> SizeHint {
        self.declared_len
            .map_or_else(SizeHint::default, SizeHint::with_exact)
    }
}
