use crate::width::{is_invisible_format, is_terminal_hazard, truncate_boundary};

pub const PUSH: &[u8] = b"\x1b[22;2t";
pub const POP: &[u8] = b"\x1b[23;2t";

// PIN(2026-12-13): design value; the tab bars of the terminals in use show 30 to 60 columns.
pub const NAME_COLUMNS: u16 = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attention {
    Idle,
    Working,
    Asking,
}

impl Attention {
    const fn mark(self) -> &'static str {
        match self {
            Attention::Idle => "",
            Attention::Working => "● ",
            Attention::Asking => "? ",
        }
    }
}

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

#[must_use]
pub fn text(folder: &str, session: Option<&str>, attention: Attention) -> String {
    let session = session.map(one_line).filter(|name| !name.is_empty());
    let folder = one_line(folder);
    let name = match (&session, folder.is_empty()) {
        (Some(name), _) => truncate_boundary(name, NAME_COLUMNS),
        (None, false) => truncate_boundary(&folder, NAME_COLUMNS),
        (None, true) => String::new(),
    };
    if name.is_empty() {
        format!("{}tongs", attention.mark())
    } else {
        format!("{}tongs · {name}", attention.mark())
    }
}

#[must_use]
pub fn folder_name(folder: &str) -> &str {
    let trimmed = folder.trim_end_matches('/');
    match trimmed.rsplit('/').next() {
        Some(last) if !last.is_empty() => last,
        _ => folder,
    }
}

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
    use crate::width::display_width;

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
        let words = "fix the narrow terminal word wrapping bug in chat display";
        assert_eq!(
            text("p", Some(words), Attention::Idle),
            "tongs · fix the narrow terminal word wrapping bug in…",
            "multi-word title cuts at word boundary with ellipsis"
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
