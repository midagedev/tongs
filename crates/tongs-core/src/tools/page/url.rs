//! Addresses: a work-folder file as a `file://` address and back, and the local web addresses `page` opens.

use std::path::{Path, PathBuf};

/// The bytes a path keeps as they are in a `file://` address: RFC 3986's unreserved characters and the separator.
fn kept(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/')
}

/// `path` (absolute) as a `file://` address, every other byte percent-encoded.
#[must_use]
pub(crate) fn file_address(path: &Path) -> String {
    let mut address = String::from("file://");
    for byte in path_bytes(path) {
        if kept(byte) {
            address.push(char::from(byte));
        } else {
            address.push('%');
            address.push(digit(byte >> 4));
            address.push(digit(byte & 0x0F));
        }
    }
    address
}

/// The hex digit of a nibble, upper case as RFC 3986 §2.1 prefers.
fn digit(nibble: u8) -> char {
    char::from_digit(u32::from(nibble), 16).map_or('0', |digit| digit.to_ascii_uppercase())
}

/// The path a `file://` address names, its query and fragment dropped and its escapes decoded; `None` for another
/// scheme, a host other than none or `localhost`, or a bad escape.
#[must_use]
pub(crate) fn file_path(address: &str) -> Option<PathBuf> {
    let rest = address.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut bytes = Vec::with_capacity(rest.len());
    let mut iter = rest.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let high = iter.next().and_then(hex)?;
            let low = iter.next().and_then(hex)?;
            bytes.push(high << 4 | low);
        } else {
            bytes.push(byte);
        }
    }
    path_of(bytes)
}

/// The address of the folder `address` is in: up to and including its last `/`, its query and fragment dropped.
#[must_use]
pub(crate) fn directory(address: &str) -> String {
    let path = address.split(['?', '#']).next().unwrap_or(address);
    path.rfind('/')
        .and_then(|at| path.get(..=at))
        .unwrap_or_default()
        .to_owned()
}

/// Whether `address` is a web address on this machine: `http` or `https` to `localhost`, `127.0.0.1` or `[::1]`, with
/// any port and path. Another host is the internet, which `page` does not open.
#[must_use]
pub(crate) fn is_local_web(address: &str) -> bool {
    let Some(rest) = address
        .strip_prefix("http://")
        .or_else(|| address.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    if authority.contains('@') {
        return false;
    }
    let (host, after) = match authority.strip_prefix('[') {
        Some(bracketed) => match bracketed.split_once(']') {
            Some((host, after)) => (host, after),
            None => return false,
        },
        None => match authority.split_once(':') {
            Some((host, port)) => (host, authority.get(host.len()..).unwrap_or(port)),
            None => (authority, ""),
        },
    };
    let port_ok = after.is_empty()
        || after
            .strip_prefix(':')
            .is_some_and(|port| !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit()));
    port_ok
        && matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "::1"
        )
}

/// A hex digit's value.
fn hex(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// A path's bytes as the system holds them.
#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;
    path.as_os_str().as_bytes().to_vec()
}

/// A path's bytes, through UTF-8 (no other systems are built).
#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().as_bytes().to_vec()
}

/// The path of these bytes.
#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "off Unix the bytes must be UTF-8, and the one signature serves both"
)]
fn path_of(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// The path of these bytes, which must be UTF-8 here.
#[cfg(not(unix))]
fn path_of(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests;
