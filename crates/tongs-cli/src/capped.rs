use std::io::{self, Read};

#[inline(never)]
pub(crate) fn read(reader: &mut dyn Read, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).is_ok_and(|read| read <= limit) {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_up_to_the_limit_is_whole_and_one_byte_over_is_refused() {
        assert_eq!(read(&mut &b"abc"[..], 3).unwrap(), Some(b"abc".to_vec()));
        assert_eq!(read(&mut &b"abcd"[..], 3).unwrap(), None);
        assert_eq!(read(&mut &b""[..], 0).unwrap(), Some(Vec::new()));
        assert_eq!(read(&mut &b"a"[..], 0).unwrap(), None);
    }
}
