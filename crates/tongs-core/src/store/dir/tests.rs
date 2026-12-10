//! The first-line read of a file that has no end: how much of it is read.

use std::io::{self, Read};

use super::{FIRST_LINE_MAX, first_line_of};
use crate::ids::SessionId;
use crate::store::{StoreError, first_line_within_bound};

/// A source of `x` that never ends and that says so when it is asked for more than the bound and one byte allow.
struct Endless {
    served: u64,
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.served <= FIRST_LINE_MAX.get() + 1,
            "the read went on past {} bytes of a file with no line end",
            self.served
        );
        buffer.fill(b'x');
        self.served += buffer.len() as u64;
        Ok(buffer.len())
    }
}

#[test]
fn a_first_line_read_stops_one_byte_past_the_bound_whatever_the_file_holds() {
    let mut endless = Endless { served: 0 };
    let line = first_line_of(&mut endless).unwrap();
    assert_eq!(
        endless.served,
        FIRST_LINE_MAX.get() + 1,
        "one byte more than the bound was asked of a source that has no end"
    );
    assert_eq!(
        line.len() as u64,
        FIRST_LINE_MAX.get() + 1,
        "and that is what was kept, which is over the bound"
    );
    let refused = first_line_within_bound(SessionId::from_bytes([1; 16]), line);
    assert!(
        matches!(&refused, Err(StoreError::FirstLineTooLong { bound, .. }) if *bound == FIRST_LINE_MAX),
        "the line is refused by name, with the bound: {refused:?}"
    );
}

#[test]
fn a_line_that_ends_within_the_bound_is_read_to_its_newline_and_no_further() {
    let mut text = vec![b'x'; 10];
    text.extend_from_slice(b"\nmore\n");
    assert_eq!(
        first_line_of(text.as_slice()).unwrap(),
        b"xxxxxxxxxx\n",
        "the first line, its newline included"
    );
    assert_eq!(
        first_line_of(&b"torn"[..]).unwrap(),
        b"torn",
        "a line with no newline yet is what there is of it"
    );
}
