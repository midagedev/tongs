//! An incremental decoder for server-sent events: byte chunks in, events out, with a chunk boundary allowed anywhere.
//!
//! It follows the WHATWG event-stream rules for what a stream of chat chunks needs: lines end in LF, CRLF or a lone CR
//! (a CR at the end of one chunk and an LF at the start of the next are one line end); a line starting with `:` is a
//! comment and is skipped; `data` lines of one event are joined with `\n`; a blank line dispatches the event; one space
//! after the colon is dropped; a leading byte-order mark is dropped; `id` and `retry` are read past and ignored.
//!
//! Two points differ from the standard on purpose. An event that the end of the body closes (no final blank line, or a
//! final line with no line end) is dispatched by [`SseDecoder::finish`] instead of dropped, so a server that forgets
//! the last newline of `data: [DONE]` still ends its stream; the caller knows which events came from `finish` and may
//! treat a half-written one as a cut. And a line or an event longer than [`MAX_EVENT_BYTES`] is an error, so a server
//! that never sends a line end cannot grow the decoder without bound.
//!
//! # Cost
//!
//! A chunk is scanned once: the unterminated tail of one chunk is carried as bytes already known to hold no line end, so
//! the next chunk's scan starts at its own first byte. An event whose `data` is one line inside one chunk is handed out
//! as a slice of that chunk, with no copy; only a line split across chunks, an event with several `data` lines, or an
//! event closed in a later chunk than it started in is copied, into buffers the decoder keeps and reuses. An `event`
//! field is copied into a vector of its own for the one event it names, which no chat stream sends.
//!
//! # State
//!
//! What the decoder remembers between calls is one value for each fact that varies on its own: the bytes of a line that
//! has not ended (`tail`), the `data` of the event being read ([`Data`], which says where those bytes are, with `buffer`
//! as the scratch they sit in when they are not a slice of the chunk), the event's `name` (an `Option`), and [`Edge`],
//! what the bytes read so far say about the next chunk. No fact is held twice, and no two fields together say which
//! phase the decoder is in; `edge` is moved by [`Edge::open_chunk`] and [`Edge::read_line`] only.

use std::fmt;
use std::ops::{ControlFlow, Range};

use memchr::{memchr, memchr2};

/// The most bytes one line, or one event's joined `data`, may hold.
// PIN(2026-12-09): design value; a chunk of a chat stream is a few hundred bytes, a whole non-stream answer a few
// hundred kilobytes, so 16 MiB is far above any sane line and far below what a hostile body could cost.
pub(crate) const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// The UTF-8 byte-order mark.
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

/// `bytes[range]`, or nothing when the range is out of bounds. Every range in this file is in bounds by construction (a
/// scan offset below the chunk's length, a range recorded from the chunk it is read back from); the empty answer keeps R2
/// without a panic path, and a fixture that loses bytes would show it.
fn within(bytes: &[u8], range: impl std::slice::SliceIndex<[u8], Output = [u8]>) -> &[u8] {
    bytes.get(range).unwrap_or_default()
}

/// Where the first line end, a CR or an LF, is in `haystack`: the scan every chunk gets, once.
fn line_end(haystack: &[u8]) -> Option<usize> {
    memchr2(b'\r', b'\n', haystack)
}

/// One dispatched event; the slices borrow from the chunk or from the decoder and live until the next call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Event<'a> {
    /// The `event` field, when the event had one.
    pub(crate) name: Option<&'a [u8]>,
    /// The `data` lines joined by `\n`.
    pub(crate) data: &'a [u8],
}

/// What a decoder calls for each event: `Break` stops it.
pub(crate) type OnEvent<'f> = dyn FnMut(Event<'_>) -> ControlFlow<()> + 'f;

/// A line or an event outgrew [`MAX_EVENT_BYTES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TooLong;

impl fmt::Display for TooLong {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a line or an event is longer than {MAX_EVENT_BYTES} bytes with no end"
        )
    }
}

/// Where the `data` of the event being read is held.
#[derive(Debug, Default)]
enum Data {
    /// No `data` line yet: a blank line dispatches nothing.
    #[default]
    None,
    /// One `data` line, a range of the chunk being fed; settled into `buffer` before the chunk is left.
    Chunk(Range<usize>),
    /// One or more lines, joined, in the decoder's buffer.
    Buffer,
}

/// What the bytes read so far say about the next chunk. A byte-order mark may open the stream's first line only, and an
/// LF may be the second half of a line end only right after a CR that ended a chunk, so both facts are one value: a CR
/// that ends a chunk has ended a line, so the first line is over by then.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Edge {
    /// No line has been read: the first one may open with a byte-order mark.
    #[default]
    Fresh,
    /// A line has been read, and no CR waits for an LF.
    Clean,
    /// The last chunk ended in a CR that ended a line, so an LF opening the next one belongs to that line end.
    AfterCr,
}

/// Whether a line may open with a byte-order mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bom {
    /// It is the stream's first line.
    Possible,
    /// An earlier line has been read: a mark is part of this one.
    Past,
}

/// How a line ended, as far as the chunk it ended in shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    /// A lone LF.
    Lf,
    /// A lone CR, followed by something other than an LF in the same chunk.
    Cr,
    /// A CR and the LF after it, both in the chunk.
    CrLf,
    /// A CR that is the chunk's last byte: an LF at the start of the next chunk is part of this line end.
    CrLast,
    /// The body ended: no line end.
    Body,
}

impl Ended {
    /// How the line ended by the byte at `end` of `chunk` ended; `end` is where a CR or an LF was found.
    fn of(chunk: &[u8], end: usize) -> Self {
        if chunk.get(end) != Some(&b'\r') {
            return Self::Lf;
        }
        match chunk.get(end + 1) {
            Some(b'\n') => Self::CrLf,
            None => Self::CrLast,
            Some(_) => Self::Cr,
        }
    }

    /// The bytes of the line end.
    fn len(self) -> usize {
        match self {
            Self::Lf | Self::Cr | Self::CrLast => 1,
            Self::CrLf => 2,
            Self::Body => 0,
        }
    }
}

impl Edge {
    /// A chunk is about to be read: the state it is read in, and the offset of its first line. An LF opening the chunk
    /// after a CR is that line end's second half and is skipped.
    fn open_chunk(self, first: Option<&u8>) -> (Self, usize) {
        match self {
            Self::AfterCr => match first {
                Some(b'\n') => (Self::Clean, 1),
                Some(_) => (Self::Clean, 0),
                // An empty chunk says nothing about the CR before it.
                None => (Self::AfterCr, 0),
            },
            Self::Fresh | Self::Clean => (self, 0),
        }
    }

    /// A line ended as `ended`: the state after it, and whether the line may open with a byte-order mark.
    fn read_line(self, ended: Ended) -> (Self, Bom) {
        let bom = match self {
            Self::Fresh => Bom::Possible,
            Self::Clean | Self::AfterCr => Bom::Past,
        };
        let next = match ended {
            Ended::CrLast => Self::AfterCr,
            Ended::Lf | Ended::Cr | Ended::CrLf | Ended::Body => Self::Clean,
        };
        (next, bom)
    }
}

impl Bom {
    /// `line` less a byte-order mark it opens with, when one may be there; `at` moves with it.
    fn strip(self, line: &[u8], at: Option<usize>) -> (&[u8], Option<usize>) {
        match self {
            Self::Past => (line, at),
            Self::Possible => match line.strip_prefix(BOM) {
                Some(rest) => (rest, at.map(|at| at + BOM.len())),
                None => (line, at),
            },
        }
    }
}

/// The decoder. Feed it chunks in order; each [`feed`](SseDecoder::feed) calls back once per event the chunk completes.
#[derive(Debug, Default)]
pub(crate) struct SseDecoder {
    /// The unterminated tail of an earlier chunk: a line that has not ended. It holds no CR or LF.
    tail: Vec<u8>,
    /// The joined `data` lines of the event being read, when they are held here.
    buffer: Vec<u8>,
    data: Data,
    /// The `event` field of the event being read, when it has had one.
    name: Option<Vec<u8>>,
    edge: Edge,
}

impl SseDecoder {
    /// Reads `chunk`, calling `on_event` once for each event it completes, in order.
    ///
    /// Stops when `on_event` returns `Break`; the rest of the chunk is then unread and the decoder must not be fed again.
    ///
    /// # Errors
    ///
    /// [`TooLong`] when a line or an event outgrows [`MAX_EVENT_BYTES`]; the decoder must not be fed again.
    pub(crate) fn feed(&mut self, chunk: &[u8], on_event: &mut OnEvent<'_>) -> Result<(), TooLong> {
        self.feed_scanning(chunk, on_event, &mut line_end)
    }

    /// [`SseDecoder::feed`] with the scan for a line end given. The decoder asks `find` for the first CR or LF of each
    /// slice it scans, and for nothing else, so a test that hands it a counting `find` sees every byte the decoder looks
    /// at (the module's "A chunk is scanned once", counted, not timed). The product's `find` is [`line_end`], called by
    /// name, so there is no indirection to pay for.
    fn feed_scanning<F: FnMut(&[u8]) -> Option<usize>>(
        &mut self,
        chunk: &[u8],
        on_event: &mut OnEvent<'_>,
        find: &mut F,
    ) -> Result<(), TooLong> {
        self.read(chunk, on_event, find)?;
        self.settle(chunk)
    }

    /// Ends the body: an unterminated last line is read as a line, and an event not closed by a blank line is
    /// dispatched as if it had been. Calls `on_event` for it, if there is one.
    ///
    /// # Errors
    ///
    /// [`TooLong`] when the last line outgrows [`MAX_EVENT_BYTES`].
    pub(crate) fn finish(&mut self, on_event: &mut OnEvent<'_>) -> Result<(), TooLong> {
        if !self.tail.is_empty() {
            let line = std::mem::take(&mut self.tail);
            let flow = self.line(&line, None, Ended::Body, &[], on_event)?;
            self.tail = line;
            self.tail.clear();
            if flow.is_break() {
                return Ok(());
            }
        }
        // A `Break` here changes nothing: the body is over.
        let _flow = self.dispatch(&[], on_event);
        Ok(())
    }

    /// The scan: the lines `chunk` ends, each handed to [`SseDecoder::line`].
    fn read<F: FnMut(&[u8]) -> Option<usize>>(
        &mut self,
        chunk: &[u8],
        on_event: &mut OnEvent<'_>,
        find: &mut F,
    ) -> Result<(), TooLong> {
        let (edge, mut at) = self.edge.open_chunk(chunk.first());
        self.edge = edge;
        while let Some(found) = find(within(chunk, at..)) {
            let end = at + found;
            let ended = Ended::of(chunk, end);
            let flow = if self.tail.is_empty() {
                self.line(within(chunk, at..end), Some(at), ended, chunk, on_event)?
            } else {
                // The line began in an earlier chunk: it is the tail and this chunk's bytes up to the line end.
                self.carry(within(chunk, at..end))?;
                let line = std::mem::take(&mut self.tail);
                let flow = self.line(&line, None, ended, chunk, on_event)?;
                self.tail = line;
                self.tail.clear();
                flow
            };
            if flow.is_break() {
                return Ok(());
            }
            at = end + ended.len();
        }
        // What is left has no line end: carry it, which no later scan will read again.
        self.carry(within(chunk, at..))
    }

    /// Adds bytes of a line that has not ended to the tail.
    fn carry(&mut self, piece: &[u8]) -> Result<(), TooLong> {
        if self.tail.len() + piece.len() > MAX_EVENT_BYTES {
            return Err(TooLong);
        }
        self.tail.extend_from_slice(piece);
        Ok(())
    }

    /// One line, without its end, which was `ended`. `at` is where it sits in `chunk`, when it does.
    fn line(
        &mut self,
        line: &[u8],
        at: Option<usize>,
        ended: Ended,
        chunk: &[u8],
        on_event: &mut OnEvent<'_>,
    ) -> Result<ControlFlow<()>, TooLong> {
        let (edge, bom) = self.edge.read_line(ended);
        self.edge = edge;
        let (line, at) = bom.strip(line, at);
        if line.is_empty() {
            return Ok(self.dispatch(chunk, on_event));
        }
        if line.first() == Some(&b':') {
            return Ok(ControlFlow::Continue(()));
        }
        let (field, value_from) = match memchr(b':', line) {
            Some(colon) => {
                // One space after the colon is not part of the value.
                let skip = usize::from(line.get(colon + 1) == Some(&b' '));
                (within(line, ..colon), colon + 1 + skip)
            }
            None => (line, line.len()),
        };
        let value = within(line, value_from..);
        match field {
            b"data" => self.add_data(value, at.map(|at| at + value_from), chunk)?,
            b"event" => self.name = Some(value.to_vec()),
            // `id`, `retry` and any other field are read past.
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Adds a `data` line: a range of the chunk when it is the event's only one so far, else joined in the buffer.
    fn add_data(&mut self, value: &[u8], at: Option<usize>, chunk: &[u8]) -> Result<(), TooLong> {
        match std::mem::take(&mut self.data) {
            Data::None => {
                if let Some(from) = at {
                    self.data = Data::Chunk(from..from + value.len());
                } else {
                    self.buffer.clear();
                    self.buffer.extend_from_slice(value);
                    self.data = Data::Buffer;
                }
            }
            Data::Chunk(first) => {
                self.buffer.clear();
                self.buffer.extend_from_slice(within(chunk, first));
                self.append_line(value)?;
            }
            Data::Buffer => self.append_line(value)?,
        }
        Ok(())
    }

    /// Joins one more `data` line to the buffer.
    fn append_line(&mut self, value: &[u8]) -> Result<(), TooLong> {
        if self.buffer.len() + 1 + value.len() > MAX_EVENT_BYTES {
            return Err(TooLong);
        }
        self.buffer.push(b'\n');
        self.buffer.extend_from_slice(value);
        self.data = Data::Buffer;
        Ok(())
    }

    /// A blank line: hands out the event if it has `data`, and starts the next one either way.
    fn dispatch(&mut self, chunk: &[u8], on_event: &mut OnEvent<'_>) -> ControlFlow<()> {
        let name = self.name.as_deref();
        let flow = match &self.data {
            Data::None => ControlFlow::Continue(()),
            Data::Chunk(range) => on_event(Event {
                name,
                data: within(chunk, range.clone()),
            }),
            Data::Buffer => on_event(Event {
                name,
                data: &self.buffer,
            }),
        };
        self.data = Data::None;
        self.name = None;
        flow
    }

    /// Before a chunk is left: a `data` line held as a range of it is copied into the buffer, since the chunk goes away.
    fn settle(&mut self, chunk: &[u8]) -> Result<(), TooLong> {
        let Data::Chunk(range) = &self.data else {
            return Ok(());
        };
        if range.len() > MAX_EVENT_BYTES {
            return Err(TooLong);
        }
        self.buffer.clear();
        self.buffer.extend_from_slice(within(chunk, range.clone()));
        self.data = Data::Buffer;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
