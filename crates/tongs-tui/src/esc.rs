//! The bytes a terminal is told: escape sequences as small functions over a byte vector.
//!
//! Nothing here does I/O. The presenter builds a frame's bytes with these and hands them to the runtime in one piece.

use crate::style::{Color, Style};

pub(crate) const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
pub(crate) const SYNC_END: &[u8] = b"\x1b[?2026l";
pub(crate) const ALT_ON: &[u8] = b"\x1b[?1049h";
pub(crate) const ALT_OFF: &[u8] = b"\x1b[?1049l";
pub(crate) const CURSOR_SHOW: &[u8] = b"\x1b[?25h";
pub(crate) const CURSOR_HIDE: &[u8] = b"\x1b[?25l";
pub(crate) const ERASE_BELOW: &[u8] = b"\x1b[J";
pub(crate) const ERASE_LINE_END: &[u8] = b"\x1b[K";
pub(crate) const ERASE_ALL: &[u8] = b"\x1b[2J";
pub(crate) const RESET: &[u8] = b"\x1b[0m";

/// The bytes that put the terminal in the modes the UI needs: bracketed paste and focus reports.
#[must_use]
pub fn setup() -> Vec<u8> {
    b"\x1b[?2004h\x1b[?1004h".to_vec()
}

/// The bytes that undo [`setup`] and leave the terminal usable: modes off, cursor shown, attributes reset.
#[must_use]
pub fn teardown() -> Vec<u8> {
    b"\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m".to_vec()
}

fn number(out: &mut Vec<u8>, n: u16) {
    let mut digits = [0u8; 5];
    let mut len = 0usize;
    let mut rest = n;
    loop {
        let digit = u8::try_from(rest % 10).unwrap_or(0);
        if let Some(slot) = digits.get_mut(len) {
            *slot = b'0' + digit;
        }
        len += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for slot in digits.iter().take(len).rev() {
        out.push(*slot);
    }
}

fn csi(out: &mut Vec<u8>, n: u16, final_byte: u8) {
    out.extend_from_slice(b"\x1b[");
    number(out, n);
    out.push(final_byte);
}

/// Cursor up `n` rows (clamped by the terminal at the top).
pub(crate) fn up(out: &mut Vec<u8>, n: u16) {
    if n > 0 {
        csi(out, n, b'A');
    }
}

/// Cursor down `n` rows (clamped by the terminal at the bottom).
pub(crate) fn down(out: &mut Vec<u8>, n: u16) {
    if n > 0 {
        csi(out, n, b'B');
    }
}

/// Cursor to a column, counted from 0.
pub(crate) fn column(out: &mut Vec<u8>, col: u16) {
    if col == 0 {
        out.push(b'\r');
    } else {
        csi(out, col.saturating_add(1), b'G');
    }
}

/// Cursor to a row and a column on the whole screen, counted from 0.
pub(crate) fn position(out: &mut Vec<u8>, row: u16, col: u16) {
    out.extend_from_slice(b"\x1b[");
    number(out, row.saturating_add(1));
    out.push(b';');
    number(out, col.saturating_add(1));
    out.push(b'H');
}

/// Sets the style from scratch: reset, then the attributes and the foreground.
pub(crate) fn sgr(out: &mut Vec<u8>, style: Style) {
    if style == Style::DEFAULT {
        out.extend_from_slice(RESET);
        return;
    }
    out.extend_from_slice(b"\x1b[0");
    for (flag, code) in [
        (crate::style::Attrs::BOLD, b'1'),
        (crate::style::Attrs::DIM, b'2'),
        (crate::style::Attrs::ITALIC, b'3'),
        (crate::style::Attrs::UNDERLINE, b'4'),
        (crate::style::Attrs::REVERSE, b'7'),
    ] {
        if style.attrs.contains(flag) {
            out.push(b';');
            out.push(code);
        }
    }
    match style.fg {
        Color::Default => {}
        Color::Ansi(n) => {
            out.push(b';');
            number(
                out,
                if n < 8 {
                    30 + u16::from(n)
                } else {
                    90 + u16::from(n.saturating_sub(8))
                },
            );
        }
        Color::Indexed(n) => {
            out.extend_from_slice(b";38;5;");
            number(out, u16::from(n));
        }
        Color::Rgb(r, g, b) => {
            out.extend_from_slice(b";38;2;");
            number(out, u16::from(r));
            out.push(b';');
            number(out, u16::from(g));
            out.push(b';');
            number(out, u16::from(b));
        }
    }
    out.push(b'm');
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk.first().copied().unwrap_or(0);
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let word = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            let index = usize::try_from((word >> shift) & 63).unwrap_or(0);
            if i <= chunk.len() {
                out.push(BASE64.get(index).copied().unwrap_or(b'='));
            } else {
                out.push(b'=');
            }
        }
    }
    out
}

/// The OSC 52 sequence that puts `text` on the system clipboard (it works over SSH). The payload is base64, so no
/// byte of `text` can end the sequence early.
#[must_use]
pub fn copy_to_clipboard(text: &str) -> Vec<u8> {
    let mut out = b"\x1b]52;c;".to_vec();
    out.extend(base64(text.as_bytes()));
    out.push(0x07);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Color, Palette, Role, Theme};

    #[test]
    fn numbers_and_moves() {
        let mut out = Vec::new();
        up(&mut out, 12);
        down(&mut out, 3);
        column(&mut out, 0);
        column(&mut out, 9);
        position(&mut out, 0, 0);
        assert_eq!(
            out, b"\x1b[12A\x1b[3B\r\x1b[10G\x1b[1;1H",
            "moves are 1-based on the wire and 0-based here"
        );
        let mut none = Vec::new();
        up(&mut none, 0);
        assert!(none.is_empty(), "a zero move writes nothing");
    }

    #[test]
    fn sgr_forms() {
        let mut out = Vec::new();
        sgr(&mut out, Style::DEFAULT);
        sgr(&mut out, Style::DEFAULT.fg(Color::Ansi(9)).bold());
        sgr(&mut out, Style::DEFAULT.fg(Color::Indexed(214)).dim());
        sgr(
            &mut out,
            Palette::new(Theme::Dark, crate::style::Depth::TrueColor).style(Role::Accent),
        );
        assert_eq!(
            String::from_utf8_lossy(&out),
            "\x1b[0m\x1b[0;1;91m\x1b[0;2;38;5;214m\x1b[0;38;2;255;143;64m",
            "default resets; ANSI-16 bright is 9x; the 256 and RGB forms are 38;5 and 38;2"
        );
    }

    #[test]
    fn osc52_payload_is_base64_of_the_text() {
        assert_eq!(
            copy_to_clipboard("hi!"),
            b"\x1b]52;c;aGkh\x07",
            "three bytes make four base64 digits"
        );
        assert_eq!(
            copy_to_clipboard("a"),
            b"\x1b]52;c;YQ==\x07",
            "one byte is padded with two '='"
        );
        assert_eq!(
            copy_to_clipboard("ab"),
            b"\x1b]52;c;YWI=\x07",
            "two bytes are padded with one '='"
        );
        assert_eq!(
            copy_to_clipboard("???>>>"),
            b"\x1b]52;c;Pz8/Pj4+\x07",
            "digits 62 and 63 are '+' and '/', never the URL-safe forms"
        );
    }
}
