use std::io::Read;

use ring::rand::{SecureRandom, SystemRandom};

use crate::hex::hex_type;
use crate::ids::IdsError;

hex_type!(HolderToken, 16, "holder token");

const RECORD_MAX: usize = 10 + 1 + 2 * 16 + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    pid: u32,
    token: HolderToken,
}

impl Holder {
    #[must_use]
    pub const fn new(pid: u32, token: HolderToken) -> Self {
        Self { pid, token }
    }

    pub fn random(pid: u32) -> Result<Self, IdsError> {
        Self::drawn(pid, |bytes| SystemRandom::new().fill(bytes))
    }

    fn drawn(
        pid: u32,
        fill: impl FnOnce(&mut [u8]) -> Result<(), ring::error::Unspecified>,
    ) -> Result<Self, IdsError> {
        let mut token = [0_u8; 16];
        fill(&mut token).map_err(|_unspecified| IdsError::NoHolderToken)?;
        Ok(Self::new(pid, HolderToken::from_bytes(token)))
    }

    #[must_use]
    pub fn fixed(n: u8) -> Self {
        Self::new(u32::from(n), HolderToken::from_bytes([n; 16]))
    }

    #[must_use]
    pub const fn pid(self) -> u32 {
        self.pid
    }

    #[must_use]
    pub const fn token(self) -> HolderToken {
        self.token
    }

    pub(super) fn record(self) -> String {
        format!("{} {}\n", self.pid, self.token)
    }

    pub(super) fn read(source: impl Read) -> Result<Self, Unnamed> {
        let mut bytes = Vec::with_capacity(RECORD_MAX + 1);
        source
            .take(RECORD_MAX as u64 + 1)
            .read_to_end(&mut bytes)
            // WHY: a file that cannot be read (another process is writing it, or the platform locks its bytes
            // against other readers) names nobody; the reason is the variant, and the cause would change nothing.
            .map_err(|_unreadable| Unnamed::Unreadable)?;
        Self::parse(&bytes)
    }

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
            .filter(|holder| holder.record().as_bytes() == bytes);
        named.ok_or(Unnamed::NotARecord)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unnamed {
    Empty,
    TooLong,
    PidOnly,
    NotARecord,
    Unreadable,
}

#[cfg(test)]
mod tests;
