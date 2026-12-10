//! The decoder against a table of streams, each split at every byte offset, at every pair of offsets, and one byte at a
//! time: the events must not depend on where the chunk boundaries fall.

use std::cell::Cell;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use super::*;

/// An event as the tests compare it: its name and its data, as text.
type Seen = (Option<String>, String);

/// What the decoder dispatches for `chunks`, fed in order; `finish` ends the body after the last one.
fn decode(chunks: &[&[u8]], finish: bool) -> Vec<Seen> {
    let mut decoder = SseDecoder::default();
    let mut seen = Vec::new();
    {
        let mut take = |event: Event<'_>| {
            seen.push((
                event
                    .name
                    .map(|name| String::from_utf8_lossy(name).into_owned()),
                String::from_utf8_lossy(event.data).into_owned(),
            ));
            ControlFlow::Continue(())
        };
        for chunk in chunks {
            decoder.feed(chunk, &mut take).expect("a fixture is short");
        }
        if finish {
            decoder.finish(&mut take).expect("a fixture is short");
        }
    }
    seen
}

/// A stream and what it holds.
struct Fixture {
    name: &'static str,
    bytes: &'static [u8],
    /// The events once the body has ended.
    events: &'static [(Option<&'static str>, &'static str)],
    /// The events that blank lines alone dispatch, before the body ends.
    before_end: &'static [(Option<&'static str>, &'static str)],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        name: "one event, LF",
        bytes: b"data: a\n\n",
        events: &[(None, "a")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "CRLF line ends",
        bytes: b"data: a\r\n\r\ndata: b\r\n\r\n",
        events: &[(None, "a"), (None, "b")],
        before_end: &[(None, "a"), (None, "b")],
    },
    Fixture {
        name: "lone CR line ends",
        bytes: b"data: a\r\rdata: b\r\r",
        events: &[(None, "a"), (None, "b")],
        before_end: &[(None, "a"), (None, "b")],
    },
    Fixture {
        name: "CR, CRLF and LF mixed",
        bytes: b"data: a\r\n\ndata: b\r\rdata: c\n\r\n",
        events: &[(None, "a"), (None, "b"), (None, "c")],
        before_end: &[(None, "a"), (None, "b"), (None, "c")],
    },
    Fixture {
        name: "several data lines are joined by a newline",
        bytes: b"data: one\ndata: two\r\ndata: three\n\n",
        events: &[(None, "one\ntwo\nthree")],
        before_end: &[(None, "one\ntwo\nthree")],
    },
    Fixture {
        name: "comments are skipped, and a blank line with no data dispatches nothing",
        bytes: b": keep-alive\n\ndata: a\n: ping\n\n:\n\n",
        events: &[(None, "a")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "a comment between two data lines does not end the event",
        bytes: b"data: one\n: note\ndata: two\n\n",
        events: &[(None, "one\ntwo")],
        before_end: &[(None, "one\ntwo")],
    },
    Fixture {
        name: "one space after the colon is dropped, no more",
        bytes: b"data:a\n\ndata:  b\n\ndata: c:d\n\n",
        events: &[(None, "a"), (None, " b"), (None, "c:d")],
        before_end: &[(None, "a"), (None, " b"), (None, "c:d")],
    },
    Fixture {
        name: "an empty data line is an event with empty data",
        bytes: b"data:\n\ndata\n\ndata: x\n\n",
        events: &[(None, ""), (None, ""), (None, "x")],
        before_end: &[(None, ""), (None, ""), (None, "x")],
    },
    Fixture {
        name: "event names last for one event",
        bytes: b"event: error\ndata: x\n\ndata: y\n\nevent: z\n\ndata: w\n\n",
        events: &[(Some("error"), "x"), (None, "y"), (None, "w")],
        before_end: &[(Some("error"), "x"), (None, "y"), (None, "w")],
    },
    Fixture {
        name: "id, retry and unknown fields are read past",
        bytes: b"id: 7\nretry: 100\nfoo: bar\ndata: x\n\n",
        events: &[(None, "x")],
        before_end: &[(None, "x")],
    },
    Fixture {
        name: "a byte-order mark at the start is dropped",
        bytes: b"\xEF\xBB\xBFdata: a\n\ndata: b\n\n",
        events: &[(None, "a"), (None, "b")],
        before_end: &[(None, "a"), (None, "b")],
    },
    Fixture {
        name: "a byte-order mark later is part of a field name",
        bytes: b"data: a\n\n\xEF\xBB\xBFdata: b\n\n",
        events: &[(None, "a")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "a byte-order mark after a blank first line is part of a field name",
        bytes: b"\n\xEF\xBB\xBFdata: a\n\ndata: b\n\n",
        events: &[(None, "b")],
        before_end: &[(None, "b")],
    },
    Fixture {
        name: "a byte-order mark after a first line that is a lone CR is part of a field name",
        bytes: b"\r\xEF\xBB\xBFdata: a\n\ndata: b\n\n",
        events: &[(None, "b")],
        before_end: &[(None, "b")],
    },
    Fixture {
        name: "escapes and multi-byte text pass through as bytes",
        bytes: "data: {\"c\":\"h\u{e9}llo \\\"q\\\"\\n\",\"d\":\"\u{1F600}\"}\n\n".as_bytes(),
        events: &[(
            None,
            "{\"c\":\"h\u{e9}llo \\\"q\\\"\\n\",\"d\":\"\u{1F600}\"}",
        )],
        before_end: &[(
            None,
            "{\"c\":\"h\u{e9}llo \\\"q\\\"\\n\",\"d\":\"\u{1F600}\"}",
        )],
    },
    Fixture {
        name: "[DONE] is an event like any other",
        bytes: b"data: {\"x\":1}\n\ndata: [DONE]\n\n",
        events: &[(None, "{\"x\":1}"), (None, "[DONE]")],
        before_end: &[(None, "{\"x\":1}"), (None, "[DONE]")],
    },
    Fixture {
        name: "blank lines before and after are harmless",
        bytes: b"\n\n\ndata: a\n\n\n\n",
        events: &[(None, "a")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "an event with no closing blank line is dispatched by the end of the body",
        bytes: b"data: a\n\ndata: b\n",
        events: &[(None, "a"), (None, "b")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "a last line with no line end is dispatched by the end of the body",
        bytes: b"data: a\n\ndata: [DONE]",
        events: &[(None, "a"), (None, "[DONE]")],
        before_end: &[(None, "a")],
    },
    Fixture {
        name: "the end of the body keeps the name and every line of the last event",
        bytes: b"data: a\n\nevent: e\ndata: b\ndata: c",
        events: &[(None, "a"), (Some("e"), "b\nc")],
        before_end: &[(None, "a")],
    },
];

fn owned(events: &[(Option<&str>, &str)]) -> Vec<Seen> {
    events
        .iter()
        .map(|(name, data)| (name.map(str::to_owned), (*data).to_owned()))
        .collect()
}

#[test]
fn every_fixture_decodes_whole() {
    for fixture in FIXTURES {
        assert_eq!(
            decode(&[fixture.bytes], true),
            owned(fixture.events),
            "{}: fed in one chunk",
            fixture.name
        );
        assert_eq!(
            decode(&[fixture.bytes], false),
            owned(fixture.before_end),
            "{}: fed in one chunk, before the body ends",
            fixture.name
        );
    }
}

#[test]
fn a_chunk_boundary_at_any_byte_offset_changes_nothing() {
    for fixture in FIXTURES {
        for cut in 0..=fixture.bytes.len() {
            let (head, tail) = fixture.bytes.split_at(cut);
            assert_eq!(
                decode(&[head, tail], true),
                owned(fixture.events),
                "{}: split at byte {cut}",
                fixture.name
            );
            assert_eq!(
                decode(&[head, tail], false),
                owned(fixture.before_end),
                "{}: split at byte {cut}, before the body ends",
                fixture.name
            );
        }
    }
}

#[test]
fn two_chunk_boundaries_at_any_pair_of_offsets_change_nothing() {
    for fixture in FIXTURES {
        for first in 0..=fixture.bytes.len() {
            for second in first..=fixture.bytes.len() {
                let (head, rest) = fixture.bytes.split_at(first);
                let (middle, tail) = rest.split_at(second - first);
                assert_eq!(
                    decode(&[head, middle, tail], true),
                    owned(fixture.events),
                    "{}: split at bytes {first} and {second}",
                    fixture.name
                );
            }
        }
    }
}

#[test]
fn one_byte_at_a_time_changes_nothing() {
    for fixture in FIXTURES {
        let singles: Vec<&[u8]> = fixture.bytes.chunks(1).collect();
        assert_eq!(
            decode(&singles, true),
            owned(fixture.events),
            "{}: fed byte by byte",
            fixture.name
        );
        assert_eq!(
            decode(&singles, false),
            owned(fixture.before_end),
            "{}: fed byte by byte, before the body ends",
            fixture.name
        );
    }
}

#[test]
fn a_cr_ending_one_chunk_and_an_lf_opening_the_next_are_one_line_end() {
    // Read as two line ends the LF would be a blank line, and "data: a" would be dispatched before "data: b" joined it.
    assert_eq!(
        decode(&[b"data: a\r", b"\ndata: b\r\n\r\n"], true),
        owned(&[(None, "a\nb")]),
        "CRLF cut between its two bytes is one line end"
    );
    assert_eq!(
        decode(&[b"data: a\r", b"\r"], true),
        owned(&[(None, "a")]),
        "CR then CR is a line end and a blank line"
    );
}

#[test]
fn the_edge_moves_by_the_table_and_no_other_way() {
    // `open_chunk`: only a chunk with a first byte settles a CR that ended the last one, and only an LF is skipped.
    let opened = [
        (Edge::Fresh, Some(b'\n'), (Edge::Fresh, 0)),
        (Edge::Fresh, Some(b'x'), (Edge::Fresh, 0)),
        (Edge::Fresh, None, (Edge::Fresh, 0)),
        (Edge::Clean, Some(b'\n'), (Edge::Clean, 0)),
        (Edge::Clean, Some(b'x'), (Edge::Clean, 0)),
        (Edge::Clean, None, (Edge::Clean, 0)),
        (Edge::AfterCr, Some(b'\n'), (Edge::Clean, 1)),
        (Edge::AfterCr, Some(b'x'), (Edge::Clean, 0)),
        (Edge::AfterCr, None, (Edge::AfterCr, 0)),
    ];
    for (edge, first, expected) in opened {
        assert_eq!(
            edge.open_chunk(first.as_ref()),
            expected,
            "{edge:?} opening a chunk that starts with {first:?}"
        );
    }
    // `read_line`: a mark is possible on the first line only, and only a CR ending a chunk leaves one waiting.
    for edge in [Edge::Fresh, Edge::Clean, Edge::AfterCr] {
        let bom = if edge == Edge::Fresh {
            Bom::Possible
        } else {
            Bom::Past
        };
        for ended in [
            Ended::Lf,
            Ended::Cr,
            Ended::CrLf,
            Ended::CrLast,
            Ended::Body,
        ] {
            let next = if ended == Ended::CrLast {
                Edge::AfterCr
            } else {
                Edge::Clean
            };
            assert_eq!(
                edge.read_line(ended),
                (next, bom),
                "{edge:?} reading a line that ended {ended:?}"
            );
        }
    }
}

#[test]
fn a_line_end_is_read_off_the_chunk_it_ends_in() {
    let ended = [
        (&b"a\nb"[..], 1, Ended::Lf, 1),
        (b"a\rb", 1, Ended::Cr, 1),
        (b"a\r\nb", 1, Ended::CrLf, 2),
        (b"a\r", 1, Ended::CrLast, 1),
        (b"a\n", 1, Ended::Lf, 1),
    ];
    for (chunk, end, expected, len) in ended {
        let got = Ended::of(chunk, end);
        assert_eq!(got, expected, "the line end at {end} of {chunk:?}");
        assert_eq!(got.len(), len, "its length");
    }
    assert_eq!(Ended::Body.len(), 0, "the end of the body has no bytes");
}

#[test]
fn a_single_line_event_inside_one_chunk_is_handed_out_without_a_copy() {
    let chunk: &[u8] = b"data: {\"a\":1}\n\ndata: x\ndata: y\n\n";
    let mut decoder = SseDecoder::default();
    let mut places = Vec::new();
    decoder
        .feed(chunk, &mut |event| {
            let inside = chunk.as_ptr_range();
            let data = event.data.as_ptr_range();
            places.push(inside.start <= data.start && data.end <= inside.end);
            ControlFlow::Continue(())
        })
        .expect("a fixture is short");
    assert_eq!(
        places,
        [true, false],
        "one data line is a slice of the chunk; two joined lines live in the decoder's buffer"
    );
}

#[test]
fn a_break_stops_the_chunk_where_the_callback_said() {
    let mut decoder = SseDecoder::default();
    let mut seen = 0;
    decoder
        .feed(b"data: a\n\ndata: b\n\ndata: c\n\n", &mut |_| {
            seen += 1;
            ControlFlow::Break(())
        })
        .expect("a fixture is short");
    assert_eq!(seen, 1, "no event is read after the callback breaks");
}

#[test]
fn a_line_with_no_end_cannot_grow_without_bound() {
    let mut decoder = SseDecoder::default();
    let megabyte = vec![b'x'; 1024 * 1024];
    let mut outcome = Ok(());
    for _ in 0..=(MAX_EVENT_BYTES / megabyte.len()) {
        outcome = decoder.feed(&megabyte, &mut |_| ControlFlow::Continue(()));
        if outcome.is_err() {
            break;
        }
    }
    assert_eq!(
        outcome,
        Err(TooLong),
        "a line past the limit is refused, not kept"
    );
}

#[test]
fn data_lines_without_a_blank_line_cannot_grow_without_bound() {
    let mut decoder = SseDecoder::default();
    let mut line = b"data: ".to_vec();
    line.extend(std::iter::repeat_n(b'x', 1024 * 1024));
    line.push(b'\n');
    let mut outcome = Ok(());
    for _ in 0..=(MAX_EVENT_BYTES / line.len()) {
        outcome = decoder.feed(&line, &mut |_| ControlFlow::Continue(()));
        if outcome.is_err() {
            break;
        }
    }
    assert_eq!(
        outcome,
        Err(TooLong),
        "joined data past the limit is refused"
    );
}

/// A line of 1 MiB fed one byte at a time, each byte its own chunk, as a slow server could send it: the event's `data`
/// after `data: `, the closing blank line sent whole. Calls `check(fed, scanned)` before each 4096th byte, with how many
/// bytes the decoder has been fed and how many it has been asked to scan, and returns the bytes of the event's `data`.
fn fed_one_byte_at_a_time(mut check: impl FnMut(usize, usize)) -> usize {
    let scanned = Cell::new(0_usize);
    let mut scan = |haystack: &[u8]| {
        scanned.set(scanned.get() + haystack.len());
        memchr2(b'\r', b'\n', haystack)
    };
    let mut decoder = SseDecoder::default();
    let mut count = 0_usize;
    let mut take = |event: Event<'_>| {
        count += event.data.len();
        ControlFlow::Continue(())
    };
    decoder
        .feed_scanning(b"data: ", &mut take, &mut scan)
        .expect("short");
    for fed in 0..(1024 * 1024) {
        if fed % 4096 == 0 {
            check("data: ".len() + fed, scanned.get());
        }
        decoder
            .feed_scanning(b"x", &mut take, &mut scan)
            .expect("under the limit");
    }
    decoder
        .feed_scanning(b"\n\n", &mut take, &mut scan)
        .expect("under the limit");
    count
}

#[test]
fn a_long_line_fed_one_byte_at_a_time_is_scanned_once() {
    // Scanning the tail again at every byte would look at a million times half a million bytes: minutes. Counted, not
    // timed: the decoder is asked to scan each byte it is fed once, so the count at any point is the bytes fed so far.
    // A decoder that rescans is over it at the first check, 4096 bytes in, and the loop stops there.
    let count = fed_one_byte_at_a_time(|fed, scanned| {
        assert_eq!(
            scanned, fed,
            "after {fed} bytes in one-byte chunks the decoder was asked to scan {scanned}: the tail is being scanned again at each chunk"
        );
    });
    assert_eq!(count, 1024 * 1024, "the event holds every byte of the line");
}

#[test]
#[ignore = "wall-clock budget: run on a quiet machine, `just budgets`"]
fn a_long_line_fed_one_byte_at_a_time_stays_inside_the_budget() {
    // The count above is what "scanned once" stands for; this is the time of the same feed, for a decoder whose scan
    // is cheap per byte and wrong in another way. The bound is far above a linear scan (tens of milliseconds) and far
    // below a rescan (minutes), for a slow shared runner.
    const BUDGET: Duration = Duration::from_secs(5);
    let started = Instant::now();
    let count = fed_one_byte_at_a_time(|fed, _| {
        assert!(
            started.elapsed() < BUDGET,
            "{fed} bytes in one-byte chunks took {:?}: the decoder is slow per chunk",
            started.elapsed()
        );
    });
    assert_eq!(count, 1024 * 1024, "the event holds every byte of the line");
}

#[test]
fn memory_follows_the_largest_event_not_the_length_of_the_stream() {
    // 4 MiB of 150-byte events in network-sized chunks: nothing the decoder keeps grows with the stream.
    let event = format!("data: {}\n\n", "x".repeat(140));
    let stream = event.repeat(4 * 1024 * 1024 / event.len());
    let mut decoder = SseDecoder::default();
    let mut events = 0_usize;
    for chunk in stream.as_bytes().chunks(1448) {
        decoder
            .feed(chunk, &mut |_| {
                events += 1;
                ControlFlow::Continue(())
            })
            .expect("events are short");
    }
    assert_eq!(
        events,
        stream.len() / event.len(),
        "every event is dispatched"
    );
    let kept = decoder.tail.capacity() + decoder.buffer.capacity();
    assert!(
        kept < 8 * 1024,
        "the decoder holds {kept} bytes of capacity after 4 MiB: it is keeping the stream"
    );
}
