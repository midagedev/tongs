//! The prefix digest (design §3.2): a SHA-256 chain over exactly the bytes a request body carries, so "list A is a
//! whole-message prefix of list B" is one comparison of B's chain at A's length with A's digest.
//!
//! The chain, frozen with journal format v1 because `assistant` entries store its values:
//!
//! - `d₀ = SHA-256("tongs-wire" ‖ version ‖ header)`: the 10 ASCII bytes `tongs-wire`, the wire version as 4 bytes
//!   big-endian, then the header bytes ([`crate::wire::WireHeader`], empty when no tools or settings are sent).
//! - `dᵢ = SHA-256(dᵢ₋₁ ‖ len(mᵢ) ‖ mᵢ)` for each message `mᵢ`, system message first: the previous 32 bytes, the
//!   message's length as 8 bytes big-endian, then its bytes.
//!
//! A request's digest is its last `dᵢ`. No URL, engine id or per-request field (`model`, `max_tokens`, …) enters.

use ring::digest::{Context, SHA256};

use crate::hex::hex_type;
use crate::wire::WireVersion;

hex_type!(
    /// One value of the prefix chain: the digest of a header and the first `n` messages of a request.
    PrefixDigest,
    32,
    "prefix digest"
);

/// The domain tag that opens every chain, so a tongs digest is never the digest of some other byte string's layout.
const DOMAIN: &[u8] = b"tongs-wire";

impl PrefixDigest {
    /// `d₀`: the digest of a request with this wire version and header and no messages yet.
    #[must_use]
    pub fn root(version: WireVersion, header: &[u8]) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(DOMAIN);
        context.update(&version.get().to_be_bytes());
        context.update(header);
        Self::finish(context)
    }

    /// `dᵢ` from `dᵢ₋₁` (`self`) and the next message's bytes.
    #[must_use]
    pub fn extend(self, message: &[u8]) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(&self.to_bytes());
        // A slice is never longer than `u64::MAX` bytes on a 64-bit target; the saturation is never taken.
        let len = u64::try_from(message.len()).unwrap_or(u64::MAX);
        context.update(&len.to_be_bytes());
        context.update(message);
        Self::finish(context)
    }

    /// The 32 bytes a finished SHA-256 context holds.
    fn finish(context: Context) -> Self {
        let mut bytes = [0u8; 32];
        for (slot, byte) in bytes.iter_mut().zip(context.finish().as_ref()) {
            *slot = *byte;
        }
        Self::from_bytes(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chain_matches_sha256_computed_outside_rust() {
        // Computed with Python's hashlib:
        //   d0 = sha256(b"tongs-wire" + (1).to_bytes(4, "big") + b"")
        //   d1 = sha256(d0 + (15).to_bytes(8, "big") + b'{"role":"user"}')
        let d0 = PrefixDigest::root(WireVersion::V1, b"");
        assert_eq!(
            d0.to_string(),
            D0_EMPTY_V1,
            "d0 is SHA-256 of the domain, the version as 4 big-endian bytes and the header"
        );
        let d1 = d0.extend(br#"{"role":"user"}"#);
        assert_eq!(
            d1.to_string(),
            D1_ROLE_USER,
            "d1 is SHA-256 of d0, the length as 8 big-endian bytes and the message"
        );
    }

    /// `sha256(b"tongs-wire\x00\x00\x00\x01")`, from Python's hashlib.
    const D0_EMPTY_V1: &str = "af97a105c69569472d983b1233b2a02fa024baa14d0937a128ac10f41a6067b2";
    /// `sha256(d0 + b"\x00\x00\x00\x00\x00\x00\x00\x0f" + b'{"role":"user"}')`, from Python's hashlib.
    const D1_ROLE_USER: &str = "693c3ed563031feb2cb6ef7e0154d10eb9dea369ddb9a03223de7722e52bf194";
}
