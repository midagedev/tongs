//! The keys typed while the start-up question waits, decoded from the bytes the probe set aside.
//!
//! This is a second decoder beside crossterm's, and it exists because crossterm's cannot be handed bytes that were read
//! already: its parser is private and runs inside its own reader, while the probe has to read standard input itself, to
//! wait for the terminal's answer to a bound. The bytes cannot be put back on the terminal either. So the keys typed during
//! the wait are decoded here, into the same messages crossterm's keys become, for the keys the UI knows:
//!
//! - printable characters (UTF-8), with Shift for an uppercase one, as crossterm reports it;
//! - Enter (CR), Tab, Backspace (DEL), Ctrl with a letter (the control bytes 1 to 26, so BS is Ctrl-H) and LF as Ctrl-J,
//!   which a cooked-mode newline typed during the wait must insert as a line and not send;
//! - Alt with any of those: `ESC` followed by the key's bytes;
//! - the arrows, Home and End (as `CSI A` or `ESC O A`), Delete, Page Up and Page Down (`CSI n ~`), and Shift-Tab (`CSI Z`);
//! - Escape: an `ESC` that nothing follows, or another `ESC` does.
//!
//! What it does not decode: function keys, Insert, cursor keys with a modifier (`CSI 1 ; 5 A`), keys of the keyboard
//! protocol (`CSI … u`), focus and mouse reports, and any other escape sequence. Every byte of such a sequence is dropped,
//! and none of it is ever typed. A control byte that has no key of the UI's (NUL, and 0x1c to 0x1f) and a byte that begins
//! no UTF-8 character are dropped too.

use tongs_tui::{Key, KeyCode, Mods, Msg};

/// `ESC`.
const ESC: u8 = 0x1b;

/// The keys of `bytes`, in order.
pub(super) fn decode_typeahead(bytes: &[u8]) -> Vec<Msg> {
    let mut keys = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (key, used) = decode_front(rest);
        keys.extend(key.map(Msg::Key));
        // A step always uses a byte, so the loop ends.
        rest = rest.get(used.max(1)..).unwrap_or(&[]);
    }
    keys
}

/// The key at the front of `bytes` (not empty), when the bytes there make one, and how many bytes the front used.
fn decode_front(bytes: &[u8]) -> (Option<Key>, usize) {
    match bytes {
        [ESC, b'[', after @ ..] => {
            let (key, used) = decode_csi(after);
            (key, used + 2)
        }
        [ESC, b'O', third, ..] => (decode_ss3(*third), 3),
        [ESC] | [ESC, ESC, ..] => (Some(Key::plain(KeyCode::Esc)), 1),
        [ESC, after @ ..] => match decode_plain(after) {
            Some((key, used)) => (Some(with_alt(key)), used + 1),
            None => (None, 1),
        },
        _ => match decode_plain(bytes) {
            Some((key, used)) => (Some(key), used),
            None => (None, 1),
        },
    }
}

/// `key` with Alt held.
const fn with_alt(key: Key) -> Key {
    Key {
        code: key.code,
        mods: Mods {
            alt: true,
            ..key.mods
        },
    }
}

/// The character `ch` as crossterm reports it typed: an uppercase one carries Shift.
fn typed(ch: char) -> Key {
    Key {
        code: KeyCode::Char(ch),
        mods: Mods {
            shift: ch.is_uppercase(),
            ..Mods::default()
        },
    }
}

/// The key a sequence `ESC O <final>` is, for the cursor keys; none for the rest (F1 to F4 among them).
fn decode_ss3(last: u8) -> Option<Key> {
    let code = match last {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        _ => return None,
    };
    Some(Key::plain(code))
}

/// The key of the CSI sequence whose bytes after `ESC [` are `after`, and how many of them it used: the parameter and
/// intermediate bytes and the final byte. An unfinished sequence uses all that is left; a byte that cannot be part of one
/// ends it before that byte, which is decoded as it comes.
fn decode_csi(after: &[u8]) -> (Option<Key>, usize) {
    let Some(end) = after.iter().position(|byte| !(0x20..=0x3f).contains(byte)) else {
        return (None, after.len());
    };
    let (Some(&last), Some(params)) = (after.get(end), after.get(..end)) else {
        return (None, after.len());
    };
    if !(0x40..=0x7e).contains(&last) {
        return (None, end);
    }
    (csi_key(params, last), end + 1)
}

/// The key of a finished CSI sequence of parameters `params` and final byte `last`.
fn csi_key(params: &[u8], last: u8) -> Option<Key> {
    let code = match (params, last) {
        ([], b'A') => KeyCode::Up,
        ([], b'B') => KeyCode::Down,
        ([], b'C') => KeyCode::Right,
        ([], b'D') => KeyCode::Left,
        ([], b'H') | (b"1" | b"7", b'~') => KeyCode::Home,
        ([], b'F') | (b"4" | b"8", b'~') => KeyCode::End,
        (b"3", b'~') => KeyCode::Delete,
        (b"5", b'~') => KeyCode::PageUp,
        (b"6", b'~') => KeyCode::PageDown,
        ([], b'Z') => {
            return Some(Key {
                code: KeyCode::Tab,
                mods: Mods {
                    shift: true,
                    ..Mods::default()
                },
            });
        }
        _ => return None,
    };
    Some(Key::plain(code))
}

/// The key a byte that begins no escape sequence is, and how many bytes it used; `None` for one that is no key of the UI's.
fn decode_plain(bytes: &[u8]) -> Option<(Key, usize)> {
    let &first = bytes.first()?;
    let key = match first {
        b'\r' => Key::plain(KeyCode::Enter),
        b'\n' => Key::ctrl('j'),
        b'\t' => Key::plain(KeyCode::Tab),
        0x7f => Key::plain(KeyCode::Backspace),
        0x01..=0x1a => Key::ctrl(char::from(b'a' + first - 1)),
        0x20..=0x7e => typed(char::from(first)),
        0x80..=0xff => return decode_utf8(bytes),
        0x00 | 0x1b..=0x1f => return None,
    };
    Some((key, 1))
}

/// The character that begins `bytes` (whose first byte is not ASCII) as a typed key, and its length in bytes.
fn decode_utf8(bytes: &[u8]) -> Option<(Key, usize)> {
    let len = match bytes.first()? {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return None,
    };
    let ch = std::str::from_utf8(bytes.get(..len)?)
        .ok()?
        .chars()
        .next()?;
    Some((typed(ch), len))
}
