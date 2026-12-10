//! The lock file's record: what names a holder, and each way a file names nobody.

use std::io::{self, Read};

use crate::ids::IdsError;

use super::{Holder, HolderToken, RECORD_MAX, Unnamed};

/// A holder with pid 4242 and a token of `n`s.
fn holder(n: u8) -> Holder {
    Holder::new(4242, HolderToken::from_bytes([n; 16]))
}

#[test]
fn a_record_reads_back_as_the_holder_that_wrote_it() {
    for holder in [
        holder(1),
        Holder::new(0, HolderToken::from_bytes([0; 16])),
        Holder::new(u32::MAX, HolderToken::from_bytes([0xab; 16])),
    ] {
        assert_eq!(
            Holder::parse(holder.record().as_bytes()),
            Ok(holder),
            "the record is the one line `<pid> <token>` and its newline"
        );
    }
    assert_eq!(
        holder(1).record(),
        format!("4242 {}\n", "01".repeat(16)),
        "the pid in decimal, a space, the token in 32 lowercase hex digits, a newline"
    );
}

#[test]
fn the_longest_record_is_the_bound_the_read_keeps() {
    let longest = Holder::new(u32::MAX, HolderToken::from_bytes([0xff; 16])).record();
    assert_eq!(
        longest.len(),
        RECORD_MAX,
        "10 digits of a u32, a space, 32 of the token and a newline"
    );
}

#[test]
fn a_file_that_is_not_the_exact_record_names_nobody_and_each_has_its_reason() {
    let good = holder(1).record();
    let token = "01".repeat(16);
    let cases: [(&str, Vec<u8>, Unnamed); 14] = [
        ("an empty file", Vec::new(), Unnamed::Empty),
        (
            "the pid-only record of an earlier build",
            b"4242".to_vec(),
            Unnamed::PidOnly,
        ),
        (
            "text that is not a record",
            b"the holder".to_vec(),
            Unnamed::NotARecord,
        ),
        ("two numbers", b"12 34".to_vec(), Unnamed::NotARecord),
        (
            "a record cut before its newline",
            good.trim_end().as_bytes().to_vec(),
            Unnamed::NotARecord,
        ),
        (
            "a record cut inside its token",
            format!("4242 {}", &token[..20]).into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "a record and more after its newline",
            format!("{good}x").into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "a record with a carriage return",
            format!("4242 {token}\r\n").into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "an upper-case token",
            format!("4242 {}\n", "ab".repeat(16).to_uppercase()).into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "a pid with a plus sign",
            format!("+4242 {token}\n").into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "a pid with a leading zero",
            format!("04242 {token}\n").into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "a pid that is no u32",
            format!("4294967296 {token}\n").into_bytes(),
            Unnamed::NotARecord,
        ),
        (
            "bytes that are not UTF-8",
            vec![0xff, 0xfe, 0x20, 0x00],
            Unnamed::NotARecord,
        ),
        ("a megabyte of text", vec![b'x'; 1 << 20], Unnamed::TooLong),
    ];
    for (what, bytes, why) in cases {
        assert_eq!(Holder::parse(&bytes), Err(why), "{what}");
    }
}

/// A source that never ends and that says so when it is asked for more than a bound allows.
struct Endless {
    served: usize,
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.served < 4096,
            "the read went on past {} bytes of a file that never ends",
            self.served
        );
        buffer.fill(b'x');
        self.served += buffer.len();
        Ok(buffer.len())
    }
}

#[test]
fn the_read_stops_one_byte_past_a_record_whatever_the_file_holds() {
    let mut endless = Endless { served: 0 };
    assert_eq!(
        Holder::read(&mut endless),
        Err(Unnamed::TooLong),
        "a file with no end names nobody"
    );
    assert_eq!(
        endless.served,
        RECORD_MAX + 1,
        "and only one byte more than a record was asked of it"
    );
}

#[test]
fn a_source_that_cannot_be_read_names_nobody() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _buffer: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::PermissionDenied))
        }
    }
    assert_eq!(
        Holder::read(Broken),
        Err(Unnamed::Unreadable),
        "a read that fails is an unknown holder, never a guess"
    );
}

#[test]
fn fixed_holders_differ_by_token_and_the_same_pid_does_not_make_them_one() {
    assert_ne!(
        holder(1),
        holder(2),
        "the pid is the same and the holders are not"
    );
    assert_ne!(
        holder(1).token(),
        holder(2).token(),
        "the token is what differs"
    );
    assert_eq!(
        Holder::fixed(7),
        Holder::fixed(7),
        "a test seat is the same on every call"
    );
}

#[test]
fn a_random_source_that_fails_is_refused_as_the_holder_s_own_case_and_one_that_fills_is_the_token()
{
    let refused = Holder::drawn(7, |_bytes| Err(ring::error::Unspecified));
    assert_eq!(
        refused,
        Err(IdsError::NoHolderToken),
        "the holder's token is its own refusal, not the id seat's"
    );
    let text = IdsError::NoHolderToken.to_string();
    assert!(
        text.starts_with("no_holder_token: ")
            && text.contains("holder")
            && !text.contains("id seat")
            && text.contains(" — "),
        "it names the holder and a way out that exists for a process that has no seat to pass: {text}"
    );
    let filled = Holder::drawn(7, |bytes| {
        bytes.fill(0x5a);
        Ok(())
    });
    assert_eq!(
        filled,
        Ok(Holder::new(7, HolderToken::from_bytes([0x5a; 16]))),
        "a source that fills gives the token it filled"
    );
}
