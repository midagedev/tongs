use tongs_tui::{Key, KeyCode, Mods, Msg};

const ESC: u8 = 0x1b;

pub(super) fn decode_typeahead(bytes: &[u8]) -> Vec<Msg> {
    let mut keys = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (key, used) = decode_front(rest);
        keys.extend(key.map(Msg::Key));
        rest = rest.get(used.max(1)..).unwrap_or(&[]);
    }
    keys
}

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

const fn with_alt(key: Key) -> Key {
    Key {
        code: key.code,
        mods: Mods {
            alt: true,
            ..key.mods
        },
    }
}

fn typed(ch: char) -> Key {
    Key {
        code: KeyCode::Char(ch),
        mods: Mods {
            shift: ch.is_uppercase(),
            ..Mods::default()
        },
    }
}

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
