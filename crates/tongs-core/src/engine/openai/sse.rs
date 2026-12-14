use std::fmt;
use std::ops::{ControlFlow, Range};

use memchr::{memchr, memchr2};

// PIN(2026-12-09): design value; a chunk of a chat stream is a few hundred bytes, a whole non-stream answer a few
// hundred kilobytes, so 16 MiB is far above any sane line and far below what a hostile body could cost.
pub(crate) const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

fn within(bytes: &[u8], range: impl std::slice::SliceIndex<[u8], Output = [u8]>) -> &[u8] {
    bytes.get(range).unwrap_or_default()
}

fn line_end(haystack: &[u8]) -> Option<usize> {
    memchr2(b'\r', b'\n', haystack)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Event<'a> {
    pub(crate) name: Option<&'a [u8]>,
    pub(crate) data: &'a [u8],
}

pub(crate) type OnEvent<'f> = dyn FnMut(Event<'_>) -> ControlFlow<()> + 'f;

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

#[derive(Debug, Default)]
enum Data {
    #[default]
    None,
    Chunk(Range<usize>),
    Buffer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Edge {
    #[default]
    Fresh,
    Clean,
    AfterCr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bom {
    Possible,
    Past,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ended {
    Lf,
    Cr,
    CrLf,
    CrLast,
    Body,
}

impl Ended {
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

    fn len(self) -> usize {
        match self {
            Self::Lf | Self::Cr | Self::CrLast => 1,
            Self::CrLf => 2,
            Self::Body => 0,
        }
    }
}

impl Edge {
    fn open_chunk(self, first: Option<&u8>) -> (Self, usize) {
        match self {
            Self::AfterCr => match first {
                Some(b'\n') => (Self::Clean, 1),
                Some(_) => (Self::Clean, 0),
                None => (Self::AfterCr, 0),
            },
            Self::Fresh | Self::Clean => (self, 0),
        }
    }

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

#[derive(Debug, Default)]
pub(crate) struct SseDecoder {
    tail: Vec<u8>,
    buffer: Vec<u8>,
    data: Data,
    name: Option<Vec<u8>>,
    edge: Edge,
}

impl SseDecoder {
    pub(crate) fn feed(&mut self, chunk: &[u8], on_event: &mut OnEvent<'_>) -> Result<(), TooLong> {
        self.feed_scanning(chunk, on_event, &mut line_end)
    }

    fn feed_scanning<F: FnMut(&[u8]) -> Option<usize>>(
        &mut self,
        chunk: &[u8],
        on_event: &mut OnEvent<'_>,
        find: &mut F,
    ) -> Result<(), TooLong> {
        self.read(chunk, on_event, find)?;
        self.settle(chunk)
    }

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
        let _flow = self.dispatch(&[], on_event);
        Ok(())
    }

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
        self.carry(within(chunk, at..))
    }

    fn carry(&mut self, piece: &[u8]) -> Result<(), TooLong> {
        if self.tail.len() + piece.len() > MAX_EVENT_BYTES {
            return Err(TooLong);
        }
        self.tail.extend_from_slice(piece);
        Ok(())
    }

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
                let skip = usize::from(line.get(colon + 1) == Some(&b' '));
                (within(line, ..colon), colon + 1 + skip)
            }
            None => (line, line.len()),
        };
        let value = within(line, value_from..);
        match field {
            b"data" => self.add_data(value, at.map(|at| at + value_from), chunk)?,
            b"event" => self.name = Some(value.to_vec()),
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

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

    fn append_line(&mut self, value: &[u8]) -> Result<(), TooLong> {
        if self.buffer.len() + 1 + value.len() > MAX_EVENT_BYTES {
            return Err(TooLong);
        }
        self.buffer.push(b'\n');
        self.buffer.extend_from_slice(value);
        self.data = Data::Buffer;
        Ok(())
    }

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
