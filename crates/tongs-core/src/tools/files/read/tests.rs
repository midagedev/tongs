use std::io::{self, Read};

use super::*;

/// A source of `len` zero bytes that counts how many it was asked to give.
struct Counting {
    left: u64,
    given: u64,
}

impl Read for Counting {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = usize::try_from(self.left).map_or(buf.len(), |left| left.min(buf.len()));
        buf.get_mut(..n).unwrap_or_default().fill(0);
        let n64 = u64::try_from(n).unwrap_or(u64::MAX);
        self.left -= n64;
        self.given += n64;
        Ok(n)
    }
}

#[test]
fn the_head_of_a_large_file_is_the_head_bytes_and_no_more_is_read() {
    let mut source = Counting {
        left: 9 * 1024 * 1024,
        given: 0,
    };
    let head = head_of(&mut source).unwrap();
    assert_eq!(
        u64::try_from(head.len()).unwrap(),
        HEAD_BYTES.get(),
        "a file over the bound gives its first HEAD_BYTES"
    );
    assert_eq!(
        source.given,
        HEAD_BYTES.get(),
        "and the source was asked for nothing past them: the refusal of an image over the read limit costs a megabyte, not 9"
    );
    let short = head_of(&b"abc"[..]).unwrap();
    assert_eq!(short, b"abc", "a file shorter than the head is all of it");
}

#[test]
fn a_head_is_the_start_of_text_unless_it_holds_a_nul_or_bytes_that_are_no_utf8() {
    assert!(
        starts_as_text(b"GIF89a format, as the converter writes it\n"),
        "text that starts like a gif is text"
    );
    assert!(starts_as_text("café".as_bytes()), "whole characters");
    let cut = &"café".as_bytes()[..4];
    assert!(
        starts_as_text(cut),
        "a head cut inside a character (the last byte of `é` is missing) is the start of text"
    );
    assert!(!starts_as_text(b"BM\x00\x00"), "a NUL is no text");
    assert!(
        !starts_as_text(b"abc\xff\xfe def"),
        "bytes that are no UTF-8 in the middle are no text, whatever follows"
    );
    assert!(
        !starts_as_text(b"\x89PNG\r\n\x1a\n"),
        "a png's first byte starts no character"
    );
}
