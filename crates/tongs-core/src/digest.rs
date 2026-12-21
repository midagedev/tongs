use ring::digest::{Context, SHA256};

use crate::hex::hex_type;
use crate::wire::WireVersion;

hex_type!(PrefixDigest, 32, "prefix digest");

const DOMAIN: &[u8] = b"tongs-wire";

impl PrefixDigest {
    #[must_use]
    pub fn root(version: WireVersion, header: &[u8]) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(DOMAIN);
        context.update(&version.get().to_be_bytes());
        context.update(header);
        Self::finish(context)
    }

    #[must_use]
    pub fn extend(self, message: &[u8]) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(&self.to_bytes());
        // WHY: a slice is never longer than `u64::MAX` bytes on a 64-bit target; the saturation is never taken.
        let len = u64::try_from(message.len()).unwrap_or(u64::MAX);
        context.update(&len.to_be_bytes());
        context.update(message);
        Self::finish(context)
    }

    #[must_use]
    pub(crate) fn of_bytes(domain: &[u8], bytes: &[u8]) -> Self {
        let mut context = Context::new(&SHA256);
        context.update(domain);
        context.update(bytes);
        Self::finish(context)
    }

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

    const D0_EMPTY_V1: &str = "af97a105c69569472d983b1233b2a02fa024baa14d0937a128ac10f41a6067b2";
    const D1_ROLE_USER: &str = "693c3ed563031feb2cb6ef7e0154d10eb9dea369ddb9a03223de7722e52bf194";
}
