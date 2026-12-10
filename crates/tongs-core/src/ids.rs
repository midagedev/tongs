//! Identity (design §3.2) and the id seat (§4.1). [`EntryId`] and [`SessionId`] are 128 bits, time-ordered and
//! random: the first 48 bits are the millisecond the id was made, the other 80 are random, so ids sort by when they
//! were made (to the millisecond) and two machines never make the same one. They are written as 32 lowercase hex
//! digits, which is also a session's directory name.
//!
//! The host passes an [`Ids`] seat; [`RandomIds`] is the production one and [`SeqIds`] makes `1, 2, 3, …` for tests,
//! so a recorded journal is the same on every run (R18).

use std::sync::atomic::{AtomicU64, Ordering};

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

use crate::clock::{Clock, SystemClock};
use crate::hex::hex_type;

hex_type!(
    /// The id of one journal entry, unique within its session and, being random, across sessions.
    EntryId,
    16,
    "entry id"
);

hex_type!(
    /// The id of one session: its journal's name in the store.
    SessionId,
    16,
    "session id"
);

/// Text that is not an id or a digest in its canonical form.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ParseIdError {
    /// The text is not exactly `digits` lowercase hex digits.
    #[error(
        "not_hex: `{text}` is not a {what} ({digits} lowercase hex digits) — copy the value as tongs printed it"
    )]
    NotHex {
        /// What the text was read as: `entry id`, `session id` or `prefix digest`.
        what: &'static str,
        /// The number of hex digits the value is written with.
        digits: usize,
        /// The text as given.
        text: String,
    },
}

/// Where tongs-core gets new ids. The host passes one in its configuration.
pub trait Ids: Send + Sync {
    /// A new entry id, never returned before by this seat.
    fn entry(&self) -> EntryId;
    /// A new session id, never returned before by this seat.
    fn session(&self) -> SessionId;
}

/// The operating system could not supply the randomness a process names itself or its ids with.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdsError {
    /// The system's random source refused to fill the 32-byte seed of [`RandomIds`].
    #[error(
        "no_randomness: the operating system's random source failed — check the machine's entropy source, or pass \
         another id seat"
    )]
    NoRandomness,
    /// The system's random source refused to fill the token a [`Holder`](crate::store::Holder) names its process by.
    /// It is its own case: there is no id seat to pass instead, and a session cannot be opened without a holder.
    #[error(
        "no_holder_token: the operating system's random source failed, so this process cannot name itself as the holder \
         of a session's lock — check the machine's entropy source, then start again"
    )]
    NoHolderToken,
}

/// The production id seat: the wall clock's millisecond, then 80 bits from a generator seeded once from the
/// operating system. The generator is SHA-256 over the seed and a counter, so after construction an id cannot fail.
#[derive(Debug)]
pub struct RandomIds {
    /// 32 bytes from the operating system, read once.
    seed: [u8; 32],
    /// How many blocks have been drawn; each block is used once.
    drawn: AtomicU64,
}

impl RandomIds {
    /// Seeds a generator from the operating system.
    ///
    /// # Errors
    ///
    /// [`IdsError::NoRandomness`] when the system's random source fails.
    pub fn new() -> Result<Self, IdsError> {
        let mut seed = [0u8; 32];
        SystemRandom::new()
            .fill(&mut seed)
            .map_err(|_unspecified| IdsError::NoRandomness)?;
        Ok(Self {
            seed,
            drawn: AtomicU64::new(0),
        })
    }

    /// The next 16-byte id: 6 bytes of the current millisecond (big-endian), then 10 drawn bytes.
    fn next(&self) -> [u8; 16] {
        let n = self.drawn.fetch_add(1, Ordering::Relaxed);
        let mut context = Context::new(&SHA256);
        context.update(&self.seed);
        context.update(&n.to_be_bytes());
        let block = context.finish();

        // The low 6 bytes of the millisecond, then the block's first 10: the zip stops at the id's 16 bytes.
        let millis = SystemClock.now().get().to_be_bytes();
        let mut id = [0u8; 16];
        for (slot, byte) in id
            .iter_mut()
            .zip(millis.iter().skip(2).chain(block.as_ref()))
        {
            *slot = *byte;
        }
        id
    }
}

impl Ids for RandomIds {
    fn entry(&self) -> EntryId {
        EntryId::from_bytes(self.next())
    }

    fn session(&self) -> SessionId {
        SessionId::from_bytes(self.next())
    }
}

/// A test seat: entry ids `1, 2, 3, …` and, separately, session ids `1, 2, 3, …`, as 128-bit big-endian numbers. Two
/// runs that make the same calls get the same ids, so a recorded journal compares byte for byte.
#[derive(Debug, Default)]
pub struct SeqIds {
    /// The last entry number returned.
    entries: AtomicU64,
    /// The last session number returned.
    sessions: AtomicU64,
}

impl SeqIds {
    /// A seat whose first entry id and first session id are both `1`.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

/// The 16 bytes of `n` as a 128-bit big-endian number.
fn numbered(n: u64) -> [u8; 16] {
    u128::from(n).to_be_bytes()
}

impl Ids for SeqIds {
    fn entry(&self) -> EntryId {
        EntryId::from_bytes(numbered(next_of(&self.entries)))
    }

    fn session(&self) -> SessionId {
        SessionId::from_bytes(numbered(next_of(&self.sessions)))
    }
}

/// Counts `counter` up by one and returns the new value (a test seat never makes 2⁶⁴ ids; it saturates if it did).
fn next_of(counter: &AtomicU64) -> u64 {
    counter.fetch_add(1, Ordering::Relaxed).saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_32_lowercase_hex_digits_and_parse_back() {
        let id = EntryId::from_bytes(numbered(255));
        assert_eq!(
            id.to_string(),
            "000000000000000000000000000000ff",
            "an id is written as 32 lowercase hex digits"
        );
        assert_eq!(
            id.to_string().parse::<EntryId>(),
            Ok(id),
            "the text parses back to the same id"
        );
        assert!(
            "000000000000000000000000000000FF"
                .parse::<EntryId>()
                .is_err(),
            "uppercase is not the canonical text and is refused"
        );
    }

    #[test]
    fn seq_ids_count_entries_and_sessions_separately() {
        let ids = SeqIds::new();
        assert_eq!(
            ids.entry(),
            EntryId::from_bytes(numbered(1)),
            "the first entry id is 1"
        );
        assert_eq!(
            ids.entry(),
            EntryId::from_bytes(numbered(2)),
            "entry ids count up by one"
        );
        assert_eq!(
            ids.session(),
            SessionId::from_bytes(numbered(1)),
            "session ids have their own counter"
        );
    }

    #[test]
    fn random_ids_differ_and_start_with_the_millisecond() {
        let ids = RandomIds::new().unwrap();
        let before = SystemClock.now().get();
        let (a, b) = (ids.entry().to_bytes(), ids.entry().to_bytes());
        assert_ne!(a, b, "two ids from one seat never repeat");
        let mut millis = [0u8; 8];
        millis[2..].copy_from_slice(&a[..6]);
        let stamped = u64::from_be_bytes(millis);
        assert!(
            stamped.abs_diff(before) < 60_000,
            "the first 48 bits are the wall clock's millisecond ({stamped} vs {before})"
        );
    }
}
