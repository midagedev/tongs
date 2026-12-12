use std::os::fd::{AsRawFd as _, OwnedFd};

use rustix::io::{Errno, read};

use super::*;

/// What `fd` holds, read to the end of the file or the stream through the descriptor itself.
fn drained(fd: &OwnedFd) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        match read(fd, &mut chunk[..]) {
            Ok(0) | Err(Errno::AGAIN) => return bytes,
            Ok(count) => bytes.extend_from_slice(chunk.get(..count).unwrap_or_default()),
            Err(Errno::INTR) => {}
            Err(error) => panic!("read the carrier: {error}"),
        }
    }
}

/// `len` bytes that are not all alike, so a cut or a repeated block shows.
fn bytes_of(len: usize) -> Vec<u8> {
    (0..len)
        .map(|at| u8::try_from(at.wrapping_mul(7) % 251).unwrap_or(0))
        .collect()
}

#[test]
fn a_socket_pair_carries_a_handoff_whole_and_then_the_end_of_the_stream() {
    // Within what any system's socket buffers take: Linux clamps them at its own limit, which is why the carrier of
    // Linux is another object.
    for len in [0, 1, 4096, 100_000] {
        let payload = bytes_of(len);
        let reader = socket::make(&payload).expect("the pair holds it");
        assert!(socket::is_one(&reader), "{len}: it is a socket");
        assert_eq!(drained(&reader), payload, "{len} bytes arrive whole");
    }
}

#[test]
fn a_socket_pair_that_cannot_hold_the_handoff_refuses_by_name_and_sends_nothing() {
    // Larger than any system's buffer limit (macOS 8 MiB [m], Linux 208 KiB by default): either the buffers cannot be
    // sized or the write takes less than the whole, and neither is a handoff that was cut and sent.
    let refused = socket::make(&vec![b'x'; 64 * 1024 * 1024]);
    assert!(
        matches!(
            refused,
            Err(LaunchError::Handover { .. } | LaunchError::TooLarge { .. })
        ),
        "named, never cut: {refused:?}"
    );
}

#[test]
fn a_regular_file_is_not_the_pair() {
    let file = std::fs::File::open(std::env::current_exe().expect("this binary")).expect("open");
    let file = OwnedFd::from(file);
    assert!(!socket::is_one(&file), "a regular file is not the pair");
}

#[cfg(target_os = "linux")]
mod memory_file {
    use rustix::fs::{MemfdFlags, memfd_create};

    use super::*;

    /// The same file opened again by name, as the second image does, and read from its start.
    fn reopened(fd: &OwnedFd) -> Vec<u8> {
        std::fs::read(format!("/dev/fd/{}", fd.as_raw_fd())).expect("open it again by name")
    }

    #[test]
    fn a_memory_file_carries_a_handoff_of_any_size_whole() {
        for len in [0, 1, 65_536, 400_000, 3 * 1024 * 1024] {
            let payload = bytes_of(len);
            let file = memfd::make(&payload).expect("the file holds it");
            assert!(memfd::is_one(&file), "{len}: sealed regular file");
            assert_eq!(reopened(&file), payload, "{len} bytes arrive whole");
        }
    }

    #[test]
    fn a_memory_file_is_sealed_so_that_nothing_can_change_it() {
        let file = memfd::make(b"environment").expect("the file holds it");
        let written = rustix::io::write(&file, b"x");
        assert!(written.is_err(), "no write after the seal: {written:?}");
        assert!(
            rustix::fs::ftruncate(&file, 0).is_err(),
            "no shrinking after the seal"
        );
    }

    #[test]
    fn a_memory_file_nobody_sealed_is_not_a_handoff() {
        let open = memfd_create(
            "tongs-test",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )
        .expect("a memory file");
        assert!(
            !memfd::is_one(&open),
            "a file anybody can still write is not the carrier"
        );
    }
}
