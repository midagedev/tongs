use std::sync::atomic::{AtomicU64, Ordering};

use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

use crate::clock::{Clock, SystemClock};
use crate::hex::hex_type;

hex_type!(EntryId, 16, "entry id");

hex_type!(SessionId, 16, "session id");

hex_type!(CacheKey, 16, "cache key");

impl CacheKey {
    // WHY: the key is the hash of the session's id and its first entry's id, both drawn from the random seat when the
    // session was made, so every reopen and branch of the journal derives the same key and no line of it changes.
    #[must_use]
    pub fn of(session: SessionId, root: EntryId) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(b"tongs cache_key v1\0");
        context.update(&session.to_bytes());
        context.update(&root.to_bytes());
        let block = context.finish();
        let mut key = [0u8; 16];
        for (slot, byte) in key.iter_mut().zip(block.as_ref()) {
            *slot = *byte;
        }
        Self(key)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ParseIdError {
    #[error(
        "not_hex: `{text}` is not a {what} ({digits} lowercase hex digits) — copy the value as tongs printed it"
    )]
    NotHex {
        what: &'static str,
        digits: usize,
        text: String,
    },
}

pub trait Ids: Send + Sync {
    fn entry(&self) -> EntryId;
    fn session(&self) -> SessionId;
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdsError {
    #[error(
        "no_randomness: the operating system's random source failed — check the machine's entropy source, or pass \
         another id seat"
    )]
    NoRandomness,
    #[error(
        "no_holder_token: the operating system's random source failed, so this process cannot name itself as the holder \
         of a session's lock — check the machine's entropy source, then start again"
    )]
    NoHolderToken,
}

#[derive(Debug)]
pub struct RandomIds {
    seed: [u8; 32],
    drawn: AtomicU64,
}

impl RandomIds {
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

    fn next(&self) -> [u8; 16] {
        let n = self.drawn.fetch_add(1, Ordering::Relaxed);
        let mut context = Context::new(&SHA256);
        context.update(&self.seed);
        context.update(&n.to_be_bytes());
        let block = context.finish();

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

#[derive(Debug, Default)]
pub struct SeqIds {
    entries: AtomicU64,
    sessions: AtomicU64,
}

impl SeqIds {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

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
    fn a_cache_key_is_the_same_for_the_same_session_differs_between_sessions_and_is_not_the_id() {
        let (session, root) = (
            SessionId::from_bytes(numbered(7)),
            EntryId::from_bytes(numbered(1)),
        );
        let key = CacheKey::of(session, root);
        assert_eq!(
            key,
            CacheKey::of(session, root),
            "derived again, the same key"
        );
        assert_ne!(
            key,
            CacheKey::of(SessionId::from_bytes(numbered(8)), root),
            "another session, another key"
        );
        assert_ne!(
            key,
            CacheKey::of(session, EntryId::from_bytes(numbered(2))),
            "another first entry, another key"
        );
        let text = key.to_string();
        assert_eq!(text.len(), 32, "32 digits: {text}");
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "lowercase hex: {text}"
        );
        assert_ne!(text, session.to_string(), "the key is not the session id");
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
