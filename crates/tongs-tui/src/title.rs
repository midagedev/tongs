//! The terminal's window (or tab) title: what the chat names itself, and the bytes that set and give it back.
//!
//! The text is pure ([`text`]): `tongs · <name>`, with a mark in front while the chat needs a glance (`● ` a run is
//! working, `? ` a card waits for the person). Whatever the name holds (a prompt is the person's, a folder is the
//! disk's), no control character, escape or bidirectional override reaches the terminal inside it: the title is written
//! between `ESC ] 2 ;` and `ESC \` (the string terminator), and a prompt must never be able to end it and start a sequence of its own.
//!
//! OSC 2 sets the window title and leaves the icon name alone; OSC 0 sets both, which terminals that have no icon name
//! (xterm.js, kitty, iTerm2, Terminal.app, tmux) treat the same, so the narrower one is written. The terminal's own
//! title is saved with `CSI 22 ; 2 t` before the first write and put back with `CSI 23 ; 2 t` ([`PUSH`], [`POP`]).

use crate::width::{display_width, is_invisible_format, is_terminal_hazard, prefix_within};

/// Saves the terminal's window title on its stack.
pub const PUSH: &[u8] = b"\x1b[22;2t";
/// Puts back the title [`PUSH`] saved.
pub const POP: &[u8] = b"\x1b[23;2t";

/// The most columns of the session's name in the title: a tab is narrow, and the front of a name says what it is.
// PIN(2026-12-13): design value; the tab bars of the terminals in use show 30 to 60 columns.
pub const NAME_COLUMNS: u16 = 48;

/// What the chat asks of the person's eyes right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    /// Nothing is running.
    Idle,
    /// A run is working.
    Working,
    /// A tool call waits for the person's decision.
    Asking,
}

impl Attention {
    /// The mark in front of the title.
    const fn mark(self) -> &'static str {
        match self {
            Attention::Idle => "",
            Attention::Working => "● ",
            Attention::Asking => "? ",
        }
    }
}

/// `text` as one line a title can carry: a control character or a bidirectional override is a space, an invisible format
/// character is dropped, and runs of white space are one space, trimmed.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for c in text.chars() {
        if is_invisible_format(c) {
            continue;
        }
        if c.is_whitespace() || is_terminal_hazard(c) {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push(' ');
        }
        gap = false;
        out.push(c);
    }
    out
}

/// `name` cut to [`NAME_COLUMNS`] columns, a cut one ending in `…`.
fn cut(name: &str) -> String {
    if display_width(name) <= NAME_COLUMNS {
        return name.to_owned();
    }
    let mut out = prefix_within(name, NAME_COLUMNS - 1).trim_end().to_owned();
    out.push('…');
    out
}

/// The title: `tongs · <session name>` when the session has one, else `tongs · <folder>`, and `tongs` when the chat has
/// neither; the mark of `attention` in front. `folder` is the work folder's last component.
#[must_use]
pub fn text(folder: &str, session: Option<&str>, attention: Attention) -> String {
    let session = session.map(one_line).filter(|name| !name.is_empty());
    let folder = one_line(folder);
    let name = match (&session, folder.is_empty()) {
        (Some(name), _) => cut(name),
        (None, false) => cut(&folder),
        (None, true) => String::new(),
    };
    if name.is_empty() {
        format!("{}tongs", attention.mark())
    } else {
        format!("{}tongs · {name}", attention.mark())
    }
}

/// The last component of a folder as the header writes it (`~/src/parser` is `parser`, `~` is `~`, `/` is `/`).
#[must_use]
pub fn folder_name(folder: &str) -> &str {
    let trimmed = folder.trim_end_matches('/');
    match trimmed.rsplit('/').next() {
        Some(last) if !last.is_empty() => last,
        _ => folder,
    }
}

/// The bytes that set the title to `title` (OSC 2 ended by the string terminator `ESC \`, not BEL: a BEL is the bell
/// to anything that reads the bytes, and the chat's own bell notice counts them). Control characters are dropped here too, so no caller
/// can write an escape through it.
#[must_use]
pub fn set(title: &str) -> Vec<u8> {
    let mut out = b"\x1b]2;".to_vec();
    out.extend(
        title
            .chars()
            .filter(|c| !is_terminal_hazard(*c))
            .collect::<String>()
            .into_bytes(),
    );
    out.extend_from_slice(b"\x1b\\");
    out
}

/// Whether the terminal's title is saved after it was written `written`: the last of [`PUSH`] and [`POP`] in it names
/// it, and `saved` stands when it holds neither.
#[must_use]
pub fn saved_after(saved: bool, written: &[u8]) -> bool {
    written
        .windows(PUSH.len())
        .rev()
        .find_map(|window| {
            if window == PUSH {
                Some(true)
            } else if window == POP {
                Some(false)
            } else {
                None
            }
        })
        .unwrap_or(saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_folder_before_a_prompt_and_the_session_after() {
        assert_eq!(text("parser", None, Attention::Idle), "tongs · parser");
        assert_eq!(
            text("parser", Some("fix the lexer"), Attention::Idle),
            "tongs · fix the lexer"
        );
        assert_eq!(text("", None, Attention::Idle), "tongs");
        assert_eq!(
            text("parser", Some("  "), Attention::Idle),
            "tongs · parser"
        );
    }

    #[test]
    fn the_state_marks_lead_the_title_and_idle_has_none() {
        assert_eq!(text("p", Some("n"), Attention::Working), "● tongs · n");
        assert_eq!(text("p", Some("n"), Attention::Asking), "? tongs · n");
        assert_eq!(text("p", Some("n"), Attention::Idle), "tongs · n");
    }

    #[test]
    fn a_long_name_is_cut_to_the_columns_with_an_ellipsis_and_wide_letters_count_two() {
        let long = "a".repeat(80);
        let titled = text("p", Some(&long), Attention::Idle);
        let name = titled.strip_prefix("tongs · ").expect("prefix");
        assert_eq!(display_width(name), NAME_COLUMNS);
        assert!(name.ends_with('…'));
        let wide = "가".repeat(40);
        let titled = text("p", Some(&wide), Attention::Idle);
        let name = titled.strip_prefix("tongs · ").expect("prefix");
        assert!(display_width(name) <= NAME_COLUMNS, "{name}");
        assert!(name.ends_with('…'));
        let fits = "a".repeat(48);
        assert_eq!(
            text("p", Some(&fits), Attention::Idle),
            format!("tongs · {fits}")
        );
    }

    #[test]
    fn a_prompt_cannot_write_an_escape_through_the_title() {
        let hostile = "\x1b]2;x\x07 and\nmore\u{9c}\u{202e}\u{200b}tail";
        let titled = text("p\x1b", Some(hostile), Attention::Idle);
        assert!(!titled.chars().any(char::is_control), "{titled:?}");
        assert!(!titled.contains('\u{202e}') && !titled.contains('\u{200b}'));
        let bytes = set(&titled);
        let written = String::from_utf8(bytes.clone()).expect("utf-8");
        assert_eq!(
            written.matches('\u{1b}').count(),
            2,
            "two escapes: the opening and the terminator"
        );
        assert_eq!(written.matches('\u{7}').count(), 0, "no BEL");
        assert_eq!(bytes.first(), Some(&0x1b));
        assert!(bytes.ends_with(b"\x1b\\"));
        let raw = set("a\x1bb\x07c\n");
        assert_eq!(raw, b"\x1b]2;abc\x1b\\", "set drops controls itself");
    }

    #[test]
    fn a_folder_name_is_the_last_component() {
        assert_eq!(folder_name("~/src/parser"), "parser");
        assert_eq!(folder_name("~/src/parser/"), "parser");
        assert_eq!(folder_name("~"), "~");
        assert_eq!(folder_name("/"), "/");
        assert_eq!(folder_name(""), "");
    }

    #[test]
    fn the_saved_flag_follows_the_last_push_or_pop() {
        assert!(!saved_after(false, b"plain"));
        assert!(saved_after(false, [PUSH, b"x"].concat().as_slice()));
        assert!(!saved_after(true, [PUSH, POP].concat().as_slice()));
        assert!(saved_after(true, b"plain"));
    }
}
