use std::borrow::Cow;

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

pub(crate) fn grapheme_width(grapheme: &str) -> u16 {
    if is_printable_ascii(grapheme) {
        return u16::try_from(grapheme.len().min(2)).unwrap_or(2);
    }
    let mut chars = grapheme.chars();
    let width = match (chars.next(), chars.next()) {
        (Some(only), None) => only.width().unwrap_or(0),
        (Some(_), Some(_)) => grapheme.width(),
        (None, _) => 0,
    };
    u16::try_from(width.min(2)).unwrap_or(2)
}

#[must_use]
pub fn display_width(text: &str) -> u16 {
    if is_printable_ascii(text) {
        return u16::try_from(text.len()).unwrap_or(u16::MAX);
    }
    if text.is_ascii() {
        let count = text.bytes().filter(|b| (0x20..=0x7e).contains(b)).count();
        return u16::try_from(count).unwrap_or(u16::MAX);
    }
    let mut sum = 0u16;
    for grapheme in text.graphemes(true) {
        sum = sum.saturating_add(grapheme_width(grapheme));
        if sum == u16::MAX {
            break;
        }
    }
    sum
}

#[must_use]
pub fn is_terminal_hazard(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[must_use]
pub(crate) fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{e0000}'..='\u{e007f}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{2060}'..='\u{2064}'
            | '\u{feff}'
            | '\u{00ad}'
            | '\u{180e}'
            | '\u{034f}'
            | '\u{115f}'
            | '\u{1160}'
            | '\u{3164}'
            | '\u{ffa0}'
    )
}

pub(crate) fn clean_cow(text: &str) -> Cow<'_, str> {
    if is_printable_ascii(text) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\t' => out.push_str("    "),
            '\u{0}'..='\u{1f}' => {
                out.push(char::from_u32(0x2400 + u32::from(c)).unwrap_or('\u{fffd}'));
            }
            '\u{7f}' => out.push('\u{2421}'),
            hazard if is_terminal_hazard(hazard) => out.push('\u{fffd}'),
            other => out.push(other),
        }
    }
    if unicode_normalization::is_nfc(&out) {
        Cow::Owned(out)
    } else {
        Cow::Owned(out.nfc().collect())
    }
}

pub(crate) fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

pub(crate) fn clean(text: &str) -> String {
    clean_cow(text).into_owned()
}

pub(crate) fn prefix_within(text: &str, max: u16) -> &str {
    prefix_and_width(text, max).0
}

pub(crate) fn prefix_and_width(text: &str, max: u16) -> (&str, u16) {
    // WHY: a text may be a line of a megabyte that is asked for one row at a time, so only what may fit is looked at.
    let most = usize::from(max);
    if let Some(row) = text.get(..most.saturating_add(1).min(text.len()))
        && is_printable_ascii(row)
    {
        let row = row.get(..most.min(row.len())).unwrap_or("");
        return (row, u16::try_from(row.len()).unwrap_or(max));
    }
    let mut used = 0u16;
    let mut end = 0usize;
    for (start, grapheme) in text.grapheme_indices(true) {
        let next = used.saturating_add(grapheme_width(grapheme));
        if next > max {
            return (text.get(..start).unwrap_or(""), used);
        }
        used = next;
        end = start + grapheme.len();
    }
    (text.get(..end).unwrap_or(""), used)
}

fn trim_trailing_cut(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ';' | ','))
}

fn boundary_prefix(prefix: &str, next: Option<char>) -> &str {
    if next.is_some_and(|c| c.is_whitespace() || matches!(c, '/' | '\\')) {
        let trimmed = trim_trailing_cut(prefix);
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    for (idx, ch) in prefix.char_indices().rev() {
        if ch.is_whitespace() {
            let head = trim_trailing_cut(prefix.get(..idx).unwrap_or(""));
            if !head.is_empty() {
                return head;
            }
        } else if matches!(ch, '/' | '\\') {
            let before = prefix.get(..idx).unwrap_or("");
            let token_before = before.rsplit(char::is_whitespace).next().unwrap_or("");
            if token_before.chars().any(|c| !matches!(c, '/' | '\\')) {
                return prefix.get(..idx + ch.len_utf8()).unwrap_or(prefix);
            }
        }
    }
    prefix.trim_end()
}

pub(crate) fn truncate_boundary(text: &str, max: u16) -> String {
    if display_width(text) <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    if max == 1 {
        return "…".to_owned();
    }
    let prefix = prefix_within(text, max - 1);
    let next = text
        .get(prefix.len()..)
        .and_then(|rest| rest.chars().next());
    let head = boundary_prefix(prefix, next);
    let mut out = String::with_capacity(head.len() + '…'.len_utf8());
    out.push_str(head);
    out.push('…');
    out
}

// WHY: a path that does not fit keeps its tail, cut at a separator (`…/tools/work`): the folder a person is judging is
// the last of it, and a cut inside a name reads as another name, so a last folder that does not fit is `…` alone.
pub(crate) fn path_tail(path: &str, max: u16) -> String {
    if display_width(path) <= max {
        return path.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let whole = path.char_indices().find_map(|(at, c)| {
        let at_separator = matches!(c, '/' | '\\') && at + c.len_utf8() < path.len();
        let tail = path.get(at..)?;
        (at_separator && display_width(tail) < max).then(|| format!("…{tail}"))
    });
    whole.unwrap_or_else(|| "…".to_owned())
}

// WHY: a row that ends in a path (`edit writing in /a/b/work`) gives up the head of that path before anything else; a row
// that does not is returned whole, for its own cut.
pub(crate) fn fit_ending_path(text: &str, max: u16) -> String {
    if display_width(text) <= max {
        return text.to_owned();
    }
    let (lead, last) = match text.rsplit_once(' ') {
        Some((lead, last)) => (format!("{lead} "), last),
        None => (String::new(), text),
    };
    let room = max.saturating_sub(display_width(&lead));
    if last.contains(['/', '\\']) && room >= 2 {
        return format!("{lead}{}", path_tail(last, room));
    }
    text.to_owned()
}

#[must_use]
pub(crate) fn suffix_within(text: &str, max: u16) -> &str {
    if is_printable_ascii(text) {
        let keep = usize::from(max).min(text.len());
        return text.get(text.len() - keep..).unwrap_or("");
    }
    let mut used = 0u16;
    let mut start = text.len();
    for (index, grapheme) in text.grapheme_indices(true).rev() {
        let next = used.saturating_add(grapheme_width(grapheme));
        if next > max {
            break;
        }
        used = next;
        start = index;
    }
    text.get(start..).unwrap_or("")
}

pub(crate) fn wrap_words(text: &str, width: u16) -> Vec<String> {
    let width = width.max(1);
    let mut rows: Vec<String> = Vec::new();
    let mut row = String::new();
    let mut used = 0u16;
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let mut rest = word;
        loop {
            let gap = u16::from(used > 0);
            let need = display_width(rest);
            if used + gap + need <= width {
                if gap == 1 {
                    row.push(' ');
                }
                row.push_str(rest);
                used += gap + need;
                break;
            }
            if used > 0 {
                rows.push(std::mem::take(&mut row));
                used = 0;
                continue;
            }
            let part = prefix_within(rest, width);
            let part = if part.is_empty() {
                rest.graphemes(true).next().unwrap_or("")
            } else {
                part
            };
            rows.push(part.to_owned());
            rest = rest.get(part.len()..).unwrap_or("");
            if rest.is_empty() {
                break;
            }
        }
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    // RE-PIN(2026-12-16, review fix): the last name too long for the row kept its own end (`…work`, `…rser`), which the
    // row that says what a permanent grant covers showed as half a name; it is `…` alone now, and every other line here
    // is as it was. FAIL-first: red against the code before at `path_tail(path, 5)`.
    #[test]
    fn a_path_that_does_not_fit_keeps_its_tail_cut_at_a_separator() {
        let path = "/srv/builds/nightly/2026-12-16/4081/checkout/parser/tools/work";
        assert_eq!(path_tail(path, 80), path, "whole where it fits");
        assert_eq!(path_tail(path, 19), "…/parser/tools/work");
        assert_eq!(
            path_tail(path, 18),
            "…/tools/work",
            "one cell short of the next folder: the tail before it, not half of it"
        );
        assert_eq!(
            path_tail(path, 5),
            "…",
            "a last folder that does not fit is not shown as the end of its name"
        );
        assert_eq!(path_tail(path, 1), "…");
        assert_eq!(path_tail(path, 0), "");
        assert_eq!(
            path_tail("C:\\Users\\me\\proj", 9),
            "…\\me\\proj",
            "a Windows path is cut at its own separator"
        );
        assert_eq!(
            path_tail("/a/한글/폴더", 8),
            "…/폴더",
            "wide names count two cells each"
        );
        for max in 1..=40u16 {
            assert!(
                display_width(&path_tail(path, max)) <= max,
                "never wider than asked at {max}"
            );
        }
    }

    #[test]
    fn a_last_folder_that_does_not_fit_is_said_as_an_ellipsis_never_as_the_end_of_a_name() {
        let row = "this command in ~/src/parser";
        assert_eq!(fit_ending_path(row, 24), "this command in …/parser");
        assert_eq!(
            fit_ending_path(row, 22),
            "this command in …",
            "`/parser` needs 7 cells and 6 are left: not `…rser`"
        );
        for max in 17..=28u16 {
            let shown = fit_ending_path(row, max);
            let path = shown.strip_prefix("this command in ").unwrap_or(&shown);
            assert!(
                path == "…" || path.starts_with("…/") || path == "~/src/parser",
                "{max} cells: the path is whole, cut at a `/`, or `…`: {shown:?}"
            );
        }
    }

    #[test]
    fn a_row_ending_in_a_path_gives_up_the_head_of_the_path_first() {
        let row = "edit writing in /srv/builds/nightly/2026-12-16/4081/checkout/parser/tools/work";
        assert_eq!(fit_ending_path(row, 200), row);
        assert_eq!(
            fit_ending_path(row, 40),
            "edit writing in …/parser/tools/work",
            "the sentence stays whole and the path loses its head"
        );
        assert_eq!(
            fit_ending_path("this exact command", 10),
            "this exact command",
            "no path: the row is returned whole, for its own cut"
        );
        for max in 20..=60u16 {
            assert!(
                display_width(&fit_ending_path(row, max)) <= max,
                "never wider than asked at {max}, where the sentence before the path fits"
            );
        }
    }

    #[test]
    fn the_invisible_format_list_names_each_group_edge_and_leaves_the_joiners_and_letters_out() {
        let listed = [
            '\u{e0000}',
            '\u{e0041}',
            '\u{e007f}',
            '\u{200b}',
            '\u{200e}',
            '\u{200f}',
            '\u{061c}',
            '\u{2060}',
            '\u{2061}',
            '\u{2064}',
            '\u{feff}',
            '\u{00ad}',
            '\u{180e}',
            '\u{034f}',
            '\u{115f}',
            '\u{1160}',
            '\u{3164}',
            '\u{ffa0}',
        ];
        for c in listed {
            assert!(
                is_invisible_format(c),
                "U+{:04X} is on the list",
                u32::from(c)
            );
        }
        let unlisted = [
            '\u{200c}',
            '\u{200d}',
            '\u{e0080}',
            '\u{2065}',
            '\u{200a}',
            '\u{1161}',
            'a',
            '한',
            ' ',
            '\u{301}',
        ];
        for c in unlisted {
            assert!(
                !is_invisible_format(c),
                "U+{:04X} is not on the list",
                u32::from(c)
            );
        }
    }

    #[test]
    fn wrap_words_fills_rows() {
        assert_eq!(
            wrap_words("one two three four", 10),
            ["one two", "three four"],
            "greedy fill"
        );
        assert_eq!(
            wrap_words("한글한글한글", 5),
            ["한글", "한글", "한글"],
            "a long word is cut by cells (two syllables fit five columns)"
        );
        assert_eq!(wrap_words("", 5), [""], "an empty line is one empty row");
    }

    #[test]
    fn suffix_keeps_the_end_whole() {
        assert_eq!(
            suffix_within("abc한글", 4),
            "한글",
            "two syllables are four cells"
        );
        assert_eq!(
            suffix_within("abc한글", 5),
            "c한글",
            "one more cell takes one more letter"
        );
        assert_eq!(
            suffix_within("abc한글", 3),
            "글",
            "a syllable is never split to fill the room"
        );
        assert_eq!(suffix_within("abc", 0), "", "no room, no text");
    }

    #[test]
    fn hangul_and_latin_widths() {
        assert_eq!(
            display_width("한글"),
            4,
            "two Hangul syllables take two cells each"
        );
        assert_eq!(display_width("ab"), 2, "ASCII takes one cell each");
        assert_eq!(
            display_width("e\u{301}"),
            1,
            "a base and a combining accent are one cell"
        );
        assert_eq!(
            display_width("\u{1112}\u{1161}\u{11ab}"),
            2,
            "a conjoining jamo triple is one wide cell"
        );
    }

    #[test]
    fn controls_never_pass_through() {
        let cleaned = clean("a\x1b]52;c;ZXZpbA==\x07b\u{9b}31m\u{202e}x");
        assert!(
            !cleaned.chars().any(char::is_control),
            "no control character may survive: {cleaned:?}"
        );
        assert!(
            cleaned.contains('\u{241b}'),
            "ESC is shown as its symbol: {cleaned:?}"
        );
    }

    #[test]
    fn what_clean_leaves_is_never_a_hazard_and_the_hazards_are_named_by_the_predicate() {
        let hazards = |text: &str| text.chars().filter(|c| is_terminal_hazard(*c)).count();
        for c in (0..=0x10_ffff).filter_map(char::from_u32) {
            let cleaned = clean(&c.to_string());
            assert_eq!(
                hazards(&cleaned),
                0,
                "U+{:04X} is cleaned into {cleaned:?}, which holds a hazard",
                u32::from(c)
            );
        }
        for hazard in [
            '\x1b', '\x7f', '\u{85}', '\u{9f}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}',
            '\n', '\t',
        ] {
            assert!(
                is_terminal_hazard(hazard),
                "U+{:04X} is a hazard",
                u32::from(hazard)
            );
        }
        for plain in [
            ' ', 'a', '한', '\u{a0}', '\u{200e}', '\u{2065}', '\u{206a}', '\u{202f}',
        ] {
            assert!(
                !is_terminal_hazard(plain),
                "U+{:04X} is text",
                u32::from(plain)
            );
        }
    }

    #[test]
    fn clean_composes_nfd_hangul() {
        assert_eq!(
            clean("\u{1112}\u{1161}\u{11ab}"),
            "한",
            "NFD Hangul comes out as the one precomposed syllable"
        );
    }

    #[test]
    fn prefix_never_splits_a_wide_grapheme() {
        assert_eq!(
            prefix_within("한글한", 3),
            "한",
            "a second wide syllable would need cells 2 and 3"
        );
        assert_eq!(
            prefix_within("한글한", 4),
            "한글",
            "exactly four cells fit two syllables"
        );
        assert_eq!(
            prefix_within("abc", 9),
            "abc",
            "a string that fits comes back whole"
        );
    }

    #[test]
    fn truncate_boundary_cuts_at_words_and_path_segments() {
        assert_eq!(
            truncate_boundary("fix the narrow terminal wrapping bug", 20),
            "fix the narrow…",
            "cuts at word boundary instead of mid-word"
        );
        assert_eq!(
            truncate_boundary(
                "the work folder is /Users/alice/projects/tongs/humpback",
                45
            ),
            "the work folder is /Users/alice/projects/…",
            "cuts long path at slash segment boundary"
        );
        assert_eq!(
            truncate_boundary("the work folder is /w; the system is linux; commands", 44),
            "the work folder is /w; the system is linux…",
            "trims trailing semicolon before ellipsis"
        );
        assert_eq!(
            truncate_boundary("한글 테스트 문장입니다 긴 제목", 16),
            "한글 테스트…",
            "wide CJK text cuts at word boundary within cell budget"
        );
        assert_eq!(
            truncate_boundary("/verylongsinglecomponent", 10),
            "/verylong…",
            "leading slash alone falls back to cell cap instead of /…"
        );
        assert_eq!(
            truncate_boundary("the work folder is /verylongsinglecomponent", 26),
            "the work folder is…",
            "leading slash after prose steps back to word boundary instead of leaving /…"
        );
        assert_eq!(
            truncate_boundary("the folder is /w; /other/path", 19),
            "the folder is /w…",
            "next slash after semicolon trims trailing semicolon before ellipsis"
        );
    }
}
