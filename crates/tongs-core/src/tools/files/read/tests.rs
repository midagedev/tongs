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

/// A work folder holding a real folder `d`, and a folder outside it that holds a file, under one temporary folder.
#[cfg(unix)]
#[tokio::test]
async fn a_read_below_a_folder_swapped_for_a_link_after_the_resolve_is_refused_and_the_file_outside_is_not_read()
 {
    use crate::workfolder::{WorkFolder, WorkFolderError};

    let top = std::env::temp_dir().join(format!("tongs-swap-read-{}", std::process::id()));
    std::fs::remove_dir_all(&top).ok();
    std::fs::create_dir_all(top.join("root/d")).expect("the work folder and a folder in it");
    std::fs::create_dir_all(top.join("outside")).expect("the folder outside");
    let top = std::fs::canonicalize(&top).expect("the folder resolves");
    std::fs::write(top.join("outside/secret.txt"), "secret").expect("a file outside");
    let work = WorkFolder::new([top.join("root")]).expect("grant the folder");
    // Resolved while `d` is a folder: the path is a list of link-free names, as the plan of a `read` holds it.
    let planned = work.resolve("d/secret.txt").expect("inside the folder");
    std::fs::rename(top.join("root/d"), top.join("root/d.moved")).expect("move the folder aside");
    std::os::unix::fs::symlink(top.join("outside"), top.join("root/d"))
        .expect("a link in its place");
    let read = crate::tools::support::blocking(&CancellationToken::new(), move |stop| {
        super::super::read_content(&planned, Bytes::new(1 << 20), stop)
    })
    .await;
    std::fs::remove_dir_all(&top).ok();
    // What was read is named only when it is an error: a file the link led to would be `Ok`, whatever it held.
    let read = read.map(|_| "a file was read");
    assert!(
        matches!(
            read,
            Err(ToolError::WorkFolder(WorkFolderError::Changed { .. }))
        ),
        "the read is refused as a path that changed, and the file the link leads to is not opened: {read:?}"
    );
}
