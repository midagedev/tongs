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

pub(crate) const KEYS_PUSH: &[u8] = b"\x1b[>1u";
pub(crate) const KEYS_POP: &[u8] = b"\x1b[<1u";
const FRESH_LINE: &[u8] = b"\r\n\x1b[J";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    Legacy,
    Disambiguated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Newline {
    pub help: &'static str,
    pub hint: &'static str,
}

impl Keys {
    #[must_use]
    pub const fn newline(self) -> Newline {
        match self {
            Keys::Legacy => Newline {
                help: "alt+enter, ctrl+j",
                hint: "ctrl+j",
            },
            Keys::Disambiguated => Newline {
                help: "shift+enter, alt+enter, ctrl+j",
                hint: "shift+enter",
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Surface {
    #[default]
    Main,
    Alternate,
}

impl Surface {
    #[must_use]
    pub fn after(self, written: &[u8]) -> Surface {
        written
            .windows(ALT_ON.len())
            .rev()
            .find_map(|window| {
                if window == ALT_ON {
                    Some(Surface::Alternate)
                } else if window == ALT_OFF {
                    Some(Surface::Main)
                } else {
                    None
                }
            })
            .unwrap_or(self)
    }

    #[must_use]
    pub const fn leave(self) -> &'static [u8] {
        match self {
            Surface::Main => b"",
            Surface::Alternate => ALT_OFF,
        }
    }
}

#[must_use]
pub fn fresh_line() -> &'static [u8] {
    FRESH_LINE
}

#[must_use]
pub fn setup(keys: Keys) -> Vec<u8> {
    let mut out = b"\x1b[?2004h\x1b[?1004h".to_vec();
    match keys {
        Keys::Legacy => {}
        Keys::Disambiguated => out.extend_from_slice(KEYS_PUSH),
    }
    out
}

#[must_use]
pub fn teardown(keys: Keys) -> Vec<u8> {
    let mut out = Vec::new();
    match keys {
        Keys::Legacy => {}
        Keys::Disambiguated => out.extend_from_slice(KEYS_POP),
    }
    out.extend_from_slice(b"\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m");
    out
}

#[must_use]
pub fn scrub() -> &'static [u8] {
    b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1l\x1b>\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m"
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

pub(crate) fn up(out: &mut Vec<u8>, n: u16) {
    if n > 0 {
        csi(out, n, b'A');
    }
}

pub(crate) fn down(out: &mut Vec<u8>, n: u16) {
    if n > 0 {
        csi(out, n, b'B');
    }
}

pub(crate) fn column(out: &mut Vec<u8>, col: u16) {
    if col == 0 {
        out.push(b'\r');
    } else {
        csi(out, col.saturating_add(1), b'G');
    }
}

pub(crate) fn position(out: &mut Vec<u8>, row: u16, col: u16) {
    out.extend_from_slice(b"\x1b[");
    number(out, row.saturating_add(1));
    out.push(b';');
    number(out, col.saturating_add(1));
    out.push(b'H');
}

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
    match style.bg {
        Color::Default => {}
        Color::Ansi(n) => {
            out.push(b';');
            number(
                out,
                if n < 8 {
                    40 + u16::from(n)
                } else {
                    100 + u16::from(n.saturating_sub(8))
                },
            );
        }
        Color::Indexed(n) => {
            out.extend_from_slice(b";48;5;");
            number(out, u16::from(n));
        }
        Color::Rgb(r, g, b) => {
            out.extend_from_slice(b";48;2;");
            number(out, u16::from(r));
            out.push(b';');
            number(out, u16::from(g));
            out.push(b';');
            number(out, u16::from(b));
        }
    }
    out.push(b'm');
}

pub(crate) const MAX_HREF_BYTES: usize = 2048;

#[must_use]
pub(crate) fn safe_href(url: &str) -> bool {
    if url.is_empty() || url.len() > MAX_HREF_BYTES {
        return false;
    }
    let allowed = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("file://")
        || url.starts_with("mailto:");
    allowed && url.chars().all(|c| !c.is_control() && !c.is_whitespace())
}

pub(crate) fn osc8_open(out: &mut Vec<u8>, url: &str, root: &str) {
    let Some(url) = crate::link::written(url, root) else {
        return;
    };
    // WHY: the rows of a link that wraps are written apart, and a terminal takes the same `id` for one link.
    out.extend_from_slice(format!("\x1b]8;id={:x};", link_id(&url)).as_bytes());
    out.extend_from_slice(url.as_bytes());
    out.extend_from_slice(b"\x1b\\");
}

fn link_id(url: &str) -> u32 {
    url.bytes().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

pub(crate) fn osc8_close(out: &mut Vec<u8>) {
    out.extend_from_slice(b"\x1b]8;;\x1b\\");
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

#[must_use]
pub fn base64(data: &[u8]) -> Vec<u8> {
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
    fn the_keyboard_protocol_is_pushed_and_popped_only_for_a_terminal_that_speaks_it() {
        assert_eq!(
            setup(Keys::Legacy),
            b"\x1b[?2004h\x1b[?1004h",
            "a terminal without the protocol is sent the modes it had before and nothing more"
        );
        assert_eq!(
            teardown(Keys::Legacy),
            b"\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m",
            "and gets back exactly those"
        );
        assert_eq!(
            setup(Keys::Disambiguated),
            b"\x1b[?2004h\x1b[?1004h\x1b[>1u",
            "level 1 (disambiguate) is pushed after the modes"
        );
        assert_eq!(
            teardown(Keys::Disambiguated),
            b"\x1b[<1u\x1b[?1004l\x1b[?2004l\x1b[?25h\x1b[0m",
            "and popped first, one level for the one pushed"
        );
    }

    #[test]
    fn scrubbing_a_terminal_leaves_the_alternate_screen_first_and_ends_with_the_modes_a_teardown_undoes()
     {
        let scrub = scrub();
        assert!(
            scrub.starts_with(ALT_OFF),
            "the screen is the main one before anything else is reset"
        );
        let modes = teardown(Keys::Legacy);
        assert!(
            scrub.ends_with(&modes),
            "and what a teardown undoes without a keyboard level is undone last"
        );
        for set in ["?1000", "?1002", "?1003", "?1006", "?1"] {
            let off = format!("\x1b[{set}l");
            assert!(
                scrub
                    .windows(off.len())
                    .any(|window| window == off.as_bytes()),
                "{set} is reset"
            );
        }
        assert!(
            !scrub.windows(3).any(|window| window == b"\x1b[<"),
            "a keyboard level is the program's own to pop: none is popped here"
        );
    }

    #[test]
    fn a_surface_is_the_one_the_last_switch_in_the_written_bytes_names() {
        let enter = [b"live".as_slice(), ALT_ON, b"tree"].concat();
        let leave = [b"tree".as_slice(), ALT_OFF, b"live"].concat();
        let both = [ALT_ON, b"x".as_slice(), ALT_OFF, b"y", ALT_ON].concat();
        for (before, written, after, what) in [
            (
                Surface::Main,
                enter.as_slice(),
                Surface::Alternate,
                "entering",
            ),
            (
                Surface::Alternate,
                leave.as_slice(),
                Surface::Main,
                "leaving",
            ),
            (
                Surface::Main,
                both.as_slice(),
                Surface::Alternate,
                "the last of several wins",
            ),
            (
                Surface::Alternate,
                b"plain text".as_slice(),
                Surface::Alternate,
                "no switch keeps it",
            ),
            (
                Surface::Main,
                b"".as_slice(),
                Surface::Main,
                "nothing written keeps it",
            ),
        ] {
            assert_eq!(before.after(written), after, "{what}");
        }
        assert_eq!(Surface::Main.leave(), b"", "the main screen is not left");
        assert_eq!(Surface::Alternate.leave(), ALT_OFF, "the alternate one is");
    }

    #[test]
    fn each_encoding_names_only_the_keys_that_add_a_line_under_it() {
        let legacy = Keys::Legacy.newline();
        let protocol = Keys::Disambiguated.newline();
        assert!(
            !legacy.help.contains("Shift") && legacy.hint != "shift+enter",
            "shift+enter arrives as Enter and sends: a legacy terminal is not told to use it ({legacy:?})"
        );
        assert!(
            protocol.help.starts_with("shift+enter") && protocol.hint == "shift+enter",
            "a terminal that tells it apart is told to ({protocol:?})"
        );
        assert!(
            legacy.help.contains("ctrl+j") && protocol.help.contains("ctrl+j"),
            "ctrl+j works under both"
        );
    }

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
        let mut bg = Vec::new();
        sgr(
            &mut bg,
            Style::DEFAULT
                .fg(Color::Rgb(1, 2, 3))
                .bg(Color::Rgb(10, 20, 30)),
        );
        assert_eq!(
            String::from_utf8_lossy(&bg),
            "\x1b[0;38;2;1;2;3;48;2;10;20;30m",
            "background RGB emits 48;2 after foreground"
        );
    }

    #[test]
    fn osc8_validates_schemes_and_rejects_control_bytes() {
        assert!(safe_href("https://example.com/a?b=1#c"));
        assert!(safe_href("http://localhost:8080/path"));
        assert!(safe_href("file:///tmp/demo.rs"));
        assert!(safe_href("mailto:dev@example.com"));
        for bad in [
            "",
            "javascript:alert(1)",
            "data:text/html,hi",
            "https://example.com/a\x1bb",
            "https://example.com/a\x07b",
            "https://example.com/a\u{009c}b",
            "https://example.com/has space",
            "https://example.com/line\nbreak",
        ] {
            assert!(!safe_href(bad), "{bad:?} must be rejected");
        }
        let mut out = Vec::new();
        osc8_open(&mut out, "https://example.com", "");
        osc8_close(&mut out);
        assert_eq!(
            out,
            b"\x1b]8;id=6fbc04d3;https://example.com\x1b\\\x1b]8;;\x1b\\"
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
