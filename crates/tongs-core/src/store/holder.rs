//! [`Holder`]: what a process calls itself in a session's lock file (design §3.5), and how the file's one line is read.
//!
//! A pid alone cannot say whose lock it is: two containers that share a state directory can both be process 1, and a
//! process that never took a lock has a pid like any other. So a process makes a random 128-bit token once, at the top
//! of its `main`, and every store of it names itself by that token; the pid beside it is for a person to read.

use std::io::Read;

use ring::rand::{SecureRandom, SystemRandom};

use crate::hex::hex_type;
use crate::ids::IdsError;

hex_type!(
    /// A process's random name for itself, made once: 128 bits, written as 32 lowercase hex digits. It is what tells a
    /// lock's holder from every other process, one with the same pid included.
    HolderToken,
    16,
    "holder token"
);

/// The most bytes a lock file's record takes: a pid (a `u32`, at most 10 digits), a space, the token (32 digits) and
/// the newline. A file longer than this is not a record, and a read of one stops after one byte more than this.
const RECORD_MAX: usize = 10 + 1 + 2 * 16 + 1;

/// Who holds a session's lock, as one process names itself: its pid, which a refusal shows, and its token, which decides
/// whether a lock is this process's. A host makes one `Holder` at the top of its `main` and gives it to every
/// [`DirStore`](super::DirStore) of the process (R18: a library reads no process input).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    /// The process id, for display.
    pid: u32,
    /// The name that decides.
    token: HolderToken,
}

impl Holder {
    /// A holder with this pid and token.
    #[must_use]
    pub const fn new(pid: u32, token: HolderToken) -> Self {
        Self { pid, token }
    }

    /// A holder for process `pid` with a token from the operating system's random source, the one
    /// [`RandomIds`](crate::ids::RandomIds) seeds from. The host reads its own pid; this reads the randomness, once.
    ///
    /// # Errors
    ///
    /// [`IdsError::NoHolderToken`] when the system's random source fails.
    pub fn random(pid: u32) -> Result<Self, IdsError> {
        Self::drawn(pid, |bytes| SystemRandom::new().fill(bytes))
    }

    /// [`Holder::random`] with the bytes' source given, so that the refusal of a source that fails is reached by a test.
    fn drawn(
        pid: u32,
        fill: impl FnOnce(&mut [u8]) -> Result<(), ring::error::Unspecified>,
    ) -> Result<Self, IdsError> {
        let mut token = [0_u8; 16];
        fill(&mut token).map_err(|_unspecified| IdsError::NoHolderToken)?;
        Ok(Self::new(pid, HolderToken::from_bytes(token)))
    }

    /// A test seat: process `n` with the token whose bytes are all `n`, the same on every run, as `SeqIds` is for ids.
    #[must_use]
    pub fn fixed(n: u8) -> Self {
        Self::new(u32::from(n), HolderToken::from_bytes([n; 16]))
    }

    /// The process id.
    #[must_use]
    pub const fn pid(self) -> u32 {
        self.pid
    }

    /// The token.
    #[must_use]
    pub const fn token(self) -> HolderToken {
        self.token
    }

    /// The record a lock file holds for this holder: `<pid> <token>` and a newline. A reader takes a file without the
    /// newline as one that was being written.
    pub(super) fn record(self) -> String {
        format!("{} {}\n", self.pid, self.token)
    }

    /// The holder `source` (a lock file) names, reading at most one byte more than a record can take.
    ///
    /// # Errors
    ///
    /// The [`Unnamed`] reason the file names nobody.
    pub(super) fn read(source: impl Read) -> Result<Self, Unnamed> {
        let mut bytes = Vec::with_capacity(RECORD_MAX + 1);
        // The bound is the read's own: a lock file is whatever a process left in it, and nothing here reads it whole.
        source
            .take(RECORD_MAX as u64 + 1)
            .read_to_end(&mut bytes)
            // R4 reason: a file that cannot be read (another process is writing it, or the platform locks its bytes
            // against other readers) names nobody; the reason is the variant, and the cause would change nothing.
            .map_err(|_unreadable| Unnamed::Unreadable)?;
        Self::parse(&bytes)
    }

    /// The holder `bytes` name.
    ///
    /// # Errors
    ///
    /// The [`Unnamed`] reason they name nobody. Only the exact record a [`Holder`] writes names one; any other text,
    /// the pid-only record of an earlier build included, is never read as a guess.
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, Unnamed> {
        if bytes.is_empty() {
            return Err(Unnamed::Empty);
        }
        if bytes.len() > RECORD_MAX {
            return Err(Unnamed::TooLong);
        }
        if bytes.iter().all(u8::is_ascii_digit) {
            return Err(Unnamed::PidOnly);
        }
        let named = std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.strip_suffix('\n'))
            .and_then(|line| line.split_once(' '))
            .and_then(|(pid, token)| Some(Self::new(pid.parse().ok()?, token.parse().ok()?)))
            // One spelling of a record: a plus sign, a leading zero or an upper-case digit is not one a holder wrote.
            .filter(|holder| holder.record().as_bytes() == bytes);
        named.ok_or(Unnamed::NotARecord)
    }
}

/// Why a lock file names no holder. The refusal for each is [`StoreError::Locked`](super::StoreError::Locked) with no
/// pid: the holder is someone, and nothing more is known of who.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unnamed {
    /// The file is empty: a holder between taking the lock and writing its record, or one that never wrote.
    Empty,
    /// The file is longer than a record can be.
    TooLong,
    /// The file is digits and nothing else: the pid-only record an earlier build wrote, or a record cut after its pid.
    /// Neither says whose token it is.
    PidOnly,
    /// The file is some other text or bytes, or a record without its newline (cut short, or being written).
    NotARecord,
    /// The file could not be read.
    Unreadable,
}

#[cfg(test)]
mod tests;
