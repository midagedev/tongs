//! The bytes the first image hands the second: a header that names the process and the length of what follows, then
//! the variables, each as `NAME NUL VALUE NUL`. A name never holds `=` or NUL and a value never holds NUL, so nothing
//! is escaped; a header that does not name this process is a handoff that was not made for it.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// The first bytes of a handoff.
const MAGIC: [u8; 8] = *b"tongsenv";

/// The most bytes a handoff holds, whatever the carrier could take.
// PIN(2026-12-12): design value, not measured. An environment and the arguments of one `exec` share one limit, which is
// 2 MiB on a default Linux stack and 1 MiB on macOS, so no real environment reaches this; it bounds what a second image
// reads from a descriptor it did not make, and a macOS socket pair is asked for no more than this.
pub(super) const MAX: usize = 8 * 1024 * 1024;

/// Why a handoff is not the one the first image made for this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandoffError {
    /// It ends inside its header.
    Short,
    /// It does not start with the marker bytes.
    Magic,
    /// It names another process: a left-over variable and descriptor, not a handoff made for this one.
    Process { expected: u32, found: u32 },
    /// The header's length is not the bytes that follow it, or is more than a handoff may hold.
    Length { header: u64, found: usize },
    /// A name or a value is not closed by its NUL.
    Unterminated,
    /// A name is empty or holds `=`.
    Name,
}

/// The handoff of `vars` made by process `pid`. A pair whose name is empty or holds `=` is not a variable any program
/// can read, so it is left out.
pub(super) fn pack(pid: u32, vars: &[(OsString, OsString)]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in vars {
        let name = name.as_bytes();
        if name.is_empty() || name.contains(&b'=') {
            continue;
        }
        body.extend_from_slice(name);
        body.push(0);
        body.extend_from_slice(value.as_bytes());
        body.push(0);
    }
    let mut bytes = Vec::with_capacity(MAGIC.len() + 4 + 8 + body.len());
    bytes.extend_from_slice(&MAGIC);
    bytes.extend_from_slice(&pid.to_le_bytes());
    bytes.extend_from_slice(&(body.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&body);
    bytes
}

/// The variables of a handoff that was made for process `pid`, in the order they were packed.
///
/// # Errors
///
/// A [`HandoffError`] naming the first thing that is wrong.
pub(super) fn unpack(bytes: &[u8], pid: u32) -> Result<Vec<(OsString, OsString)>, HandoffError> {
    let (magic, rest) = bytes
        .split_at_checked(MAGIC.len())
        .ok_or(HandoffError::Short)?;
    if magic != MAGIC {
        return Err(HandoffError::Magic);
    }
    let (from, rest) = rest.split_first_chunk::<4>().ok_or(HandoffError::Short)?;
    let found = u32::from_le_bytes(*from);
    if found != pid {
        return Err(HandoffError::Process {
            expected: pid,
            found,
        });
    }
    let (length, body) = rest.split_first_chunk::<8>().ok_or(HandoffError::Short)?;
    let header = u64::from_le_bytes(*length);
    if usize::try_from(header).ok() != Some(body.len()) || body.len() > MAX {
        return Err(HandoffError::Length {
            header,
            found: body.len(),
        });
    }
    let mut vars = Vec::new();
    let mut rest = body;
    while !rest.is_empty() {
        let (name, after) = field(rest)?;
        let (value, after) = field(after)?;
        if name.is_empty() || name.contains(&b'=') {
            return Err(HandoffError::Name);
        }
        vars.push((
            OsString::from_vec(name.to_vec()),
            OsString::from_vec(value.to_vec()),
        ));
        rest = after;
    }
    Ok(vars)
}

/// The bytes up to the first NUL, and what follows it.
fn field(bytes: &[u8]) -> Result<(&[u8], &[u8]), HandoffError> {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(HandoffError::Unterminated)?;
    let (item, rest) = bytes
        .split_at_checked(end)
        .ok_or(HandoffError::Unterminated)?;
    Ok((item, rest.get(1..).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars() -> Vec<(OsString, OsString)> {
        vec![
            (OsString::from("A"), OsString::from("1")),
            (OsString::from("EMPTY"), OsString::new()),
            (
                OsString::from("BYTES"),
                OsString::from_vec(vec![0xff, 0xfe, b'x']),
            ),
        ]
    }

    #[test]
    fn what_is_packed_is_unpacked_byte_for_byte_and_in_order() {
        let bytes = pack(7, &vars());
        assert_eq!(unpack(&bytes, 7), Ok(vars()), "the same pairs come back");
    }

    #[test]
    fn an_empty_environment_is_a_handoff_too() {
        assert_eq!(unpack(&pack(7, &[]), 7), Ok(Vec::new()));
    }

    #[test]
    fn a_pair_that_no_program_can_read_is_left_out_of_the_handoff() {
        let odd = vec![
            (OsString::new(), OsString::from("x")),
            (OsString::from("A=B"), OsString::from("y")),
            (OsString::from("OK"), OsString::from("z")),
        ];
        assert_eq!(
            unpack(&pack(1, &odd), 1),
            Ok(vec![(OsString::from("OK"), OsString::from("z"))]),
            "only the pair with a real name is handed over"
        );
    }

    #[test]
    fn a_handoff_made_for_another_process_is_refused_by_name() {
        let bytes = pack(7, &vars());
        assert_eq!(
            unpack(&bytes, 8),
            Err(HandoffError::Process {
                expected: 8,
                found: 7
            }),
            "a stale descriptor never reads as this process's environment"
        );
    }

    #[test]
    fn bytes_that_are_not_a_handoff_are_each_refused_by_their_own_name() {
        let good = pack(7, &vars());
        assert_eq!(unpack(&[], 7), Err(HandoffError::Short));
        assert_eq!(unpack(b"tongsenv\x07\x00", 7), Err(HandoffError::Short));
        let mut wrong = good.clone();
        wrong[0] = b'X';
        assert_eq!(unpack(&wrong, 7), Err(HandoffError::Magic));
        let cut = &good[..good.len() - 1];
        assert!(
            matches!(unpack(cut, 7), Err(HandoffError::Length { .. })),
            "a handoff that ends early is a length error"
        );
        let mut unclosed = pack(7, &[]);
        unclosed.truncate(8 + 4);
        unclosed.extend_from_slice(&3_u64.to_le_bytes());
        unclosed.extend_from_slice(b"AB\x00");
        assert_eq!(unpack(&unclosed, 7), Err(HandoffError::Unterminated));
        let mut nameless = pack(7, &[]);
        nameless.truncate(8 + 4);
        nameless.extend_from_slice(&3_u64.to_le_bytes());
        nameless.extend_from_slice(b"\x00v\x00");
        assert_eq!(unpack(&nameless, 7), Err(HandoffError::Name));
    }
}
