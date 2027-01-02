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

// PIN(2027-01-02): design value. A width stops here: wider than any screen, and eight of them add up within a `u16`,
// so a row may sum the widths of its pieces whatever text a model, a tool or a person sent.
pub(crate) const WIDEST: u16 = u16::MAX / 8;

#[must_use]
pub fn display_width(text: &str) -> u16 {
    if is_printable_ascii(text) {
        return u16::try_from(text.len()).unwrap_or(WIDEST).min(WIDEST);
    }
    if text.is_ascii() {
        let count = text.bytes().filter(|b| (0x20..=0x7e).contains(b)).count();
        return u16::try_from(count).unwrap_or(WIDEST).min(WIDEST);
    }
    let mut sum = 0u16;
    for grapheme in text.graphemes(true) {
        sum = sum.saturating_add(grapheme_width(grapheme));
        if sum >= WIDEST {
            return WIDEST;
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
    let mut rows = Rows::new(width);
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let gap = u16::from(rows.used > 0);
        if rows.holds(word, gap) {
            if gap == 1 {
                rows.push(" ", 1);
            }
        } else {
            rows.start();
        }
        rows.word(word);
    }
    rows.done()
}

struct Rows {
    done: Vec<String>,
    row: String,
    used: u16,
    width: u16,
}

impl Rows {
    fn new(width: u16) -> Rows {
        Rows {
            done: Vec::new(),
            row: String::new(),
            used: 0,
            width: width.max(1),
        }
    }

    fn holds(&self, word: &str, beside: u16) -> bool {
        let (piece, cells) = prefix_and_width(word, self.width);
        let taken = self.used.saturating_add(beside);
        piece.len() == word.len() && taken.saturating_add(cells) <= self.width
    }

    fn push(&mut self, text: &str, cells: u16) {
        self.row.push_str(text);
        self.used = self.used.saturating_add(cells);
    }

    fn start(&mut self) {
        if self.used > 0 {
            self.done.push(std::mem::take(&mut self.row));
            self.used = 0;
        }
    }

    fn word(&mut self, word: &str) {
        let mut rest = word;
        while !rest.is_empty() {
            let room = self.width.saturating_sub(self.used);
            let (mut piece, mut cells) = prefix_and_width(rest, room);
            if piece.is_empty() && self.used > 0 {
                self.start();
                continue;
            }
            if piece.is_empty() {
                piece = rest.graphemes(true).next().unwrap_or(rest);
                cells = grapheme_width(piece).max(1);
            }
            self.push(piece, cells);
            rest = rest.get(piece.len()..).unwrap_or("");
        }
    }

    fn done(mut self) -> Vec<String> {
        if !self.row.is_empty() || self.done.is_empty() {
            self.done.push(self.row);
        }
        self.done
    }
}

pub(crate) const SHOWN_SPACE: char = '\u{2420}';
pub(crate) const SHOWN_TAB: char = '\u{2409}';

// WHY: a letter that draws nothing, or a blank that is no plain space, makes one name look like another.
pub(crate) fn is_unseen(c: char) -> bool {
    if c.is_ascii() || matches!(c, '\u{ac00}'..='\u{d7a3}' | '\u{4e00}'..='\u{9fff}') {
        return false;
    }
    let joins = |c| {
        matches!(c, '\u{1160}'..='\u{11ff}' | '\u{d7b0}'..='\u{d7ff}')
            || unicode_normalization::char::is_combining_mark(c)
    };
    c.is_whitespace()
        || is_terminal_hazard(c)
        || is_invisible_format(c)
        || matches!(
            c,
            '\u{2800}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{e0100}'..='\u{e01ef}'
        )
        || (c.width().unwrap_or(0) == 0 && !joins(c))
}

// WHY: a command or a path is read to decide on it, so what no one sees there is drawn: a tab and a space at a line's
// end as signs, any other blank or invisible letter by its number.
pub(crate) fn exact_lines(text: &str) -> Cow<'_, str> {
    let is_plain = !text.contains('\t') && !text.ends_with(' ') && !text.contains(" \n");
    if is_plain && (text.is_ascii() || !text.contains(is_unseen)) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    for (at, line) in text.split('\n').enumerate() {
        if at > 0 {
            out.push('\n');
        }
        let seen = line.trim_end_matches(' ');
        for c in seen.chars() {
            match c {
                '\t' => out.push(SHOWN_TAB),
                c if is_unseen(c) => out.extend(c.escape_unicode()),
                c => out.push(c),
            }
        }
        out.extend(std::iter::repeat_n(SHOWN_SPACE, line.len() - seen.len()));
    }
    Cow::Owned(out)
}

pub(crate) fn exact(text: &str) -> Cow<'_, str> {
    let lines = exact_lines(text);
    let rest = lines.trim_start_matches(' ');
    let spaces = lines.len() - rest.len();
    if spaces == 0 {
        return lines;
    }
    let mut out: String = std::iter::repeat_n(SHOWN_SPACE, spaces).collect();
    out.push_str(rest);
    Cow::Owned(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Long {
    OnItsOwnRow,
    BesideTheLast,
}

// WHY: every space can be counted on the rows. A row that ends before its last cell ended at one space; a run of them
// that a row's end would hide is drawn as signs.
pub(crate) fn wrap_exact(text: &str, width: u16, long: Long) -> Vec<String> {
    let mut rows = Rows::new(width);
    let mut rest = text;
    while !rest.is_empty() {
        let (word, after) = rest.split_at(rest.find(' ').unwrap_or(rest.len()));
        let next = after.trim_start_matches(' ');
        let spaces = after.len() - next.len();
        if !rows.takes(word, u16::from(spaces == 1 && !next.is_empty()), long) {
            rows.start();
        }
        rows.word(word);
        if !next.is_empty() {
            rows.spaces(spaces, next, long);
        }
        rest = next;
    }
    rows.done()
}

// PIN(2026-12-14): design value. A wrapped line keeps its indent while this many cells of text still fit beside it.
pub(crate) const HANG_MIN_ROOM: u16 = 4;

// WHY: one way to draw a command, on the card that asks about it and in the inspector that says what ran.
pub(crate) fn command_lines(command: &str, width: u16) -> Vec<String> {
    let mut rows = Vec::new();
    for line in exact_lines(command).split('\n') {
        let line = clean(line);
        let words = line.trim_start_matches(' ');
        let indent = u16::try_from(line.len() - words.len()).unwrap_or(u16::MAX);
        let (pad, words) = if indent.saturating_add(HANG_MIN_ROOM) <= width {
            (indent, words)
        } else {
            (0, line.as_str())
        };
        let lead = " ".repeat(usize::from(pad));
        let parts = wrap_exact(words, width - pad, Long::OnItsOwnRow);
        rows.extend(parts.iter().map(|part| format!("{lead}{part}")));
    }
    rows
}

impl Rows {
    fn takes(&self, word: &str, beside: u16, long: Long) -> bool {
        let is_long = prefix_within(word, self.width).len() < word.len();
        if is_long && long == Long::BesideTheLast {
            let room = self.width.saturating_sub(self.used);
            return !prefix_within(word, room).is_empty();
        }
        self.holds(word, beside)
    }

    fn spaces(&mut self, count: usize, next: &str, long: Long) {
        let (word, after) = next.split_at(next.find(' ').unwrap_or(next.len()));
        let beside = after.starts_with(' ') && !after.starts_with("  ") && after.len() > 1;
        let cells = u16::try_from(count).unwrap_or(WIDEST).min(WIDEST);
        let mut there = Rows::new(self.width);
        there.used = self.used.saturating_add(cells);
        if there.takes(word, u16::from(beside), long) {
            self.push(&" ".repeat(count), cells);
            return;
        }
        let left = self.width.saturating_sub(self.used);
        // WHY: a wide letter leaves the last cell empty too, so a space there would look like none.
        let is_told = left > 1 || left == 1 && !next.graphemes(true).next().is_some_and(is_wide);
        if count == 1 && self.used > 0 && is_told {
            self.start();
            return;
        }
        for _ in 0..count {
            if self.used >= self.width {
                self.start();
            }
            self.row.push(SHOWN_SPACE);
            self.used = self.used.saturating_add(1);
        }
    }
}

fn is_wide(grapheme: &str) -> bool {
    grapheme_width(grapheme) > 1
}

#[cfg(test)]
mod tests {
    use super::*;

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

    // WHY: what a reader can know from the rows alone: a row that stops short of its last cell ended at one space,
    // and the one cell a wide letter leaves empty is no space.
    fn read_back(rows: &[String], width: u16) -> String {
        let mut out = String::new();
        for (at, row) in rows.iter().enumerate() {
            let seen = row.trim_end_matches(' ');
            out.push_str(seen);
            let Some(next) = rows.get(at + 1) else {
                continue;
            };
            let left = width.saturating_sub(display_width(seen));
            let is_sign = seen.ends_with(SHOWN_SPACE) || next.starts_with(SHOWN_SPACE);
            let is_wide = next.graphemes(true).next().is_some_and(is_wide);
            if !is_sign && (left > 1 || left == 1 && !is_wide) {
                out.push(' ');
            }
        }
        out.replace(SHOWN_SPACE, " ").replace(SHOWN_TAB, "\t")
    }

    #[test]
    fn every_space_and_tab_can_be_read_back_from_the_rows_at_any_width() {
        let letters = ['a', ' ', 'b', ' ', '한', '\t', ' ', '/'];
        let mut texts: Vec<String> = [
            "rm -rf \"Client  A\"",
            "rm -rf notes ",
            "a\tb",
            "  two before",
            "",
        ]
        .map(str::to_owned)
        .to_vec();
        let mut seed = 7_u64;
        for _ in 0..4_000 {
            let mut text = String::new();
            for _ in 0..=seed % 23 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let at = usize::try_from(seed >> 61).unwrap();
                text.push(letters[at]);
            }
            texts.push(text);
        }
        for text in texts {
            for width in 2..=14 {
                let rows = wrap_exact(&clean(&exact(&text)), width, Long::OnItsOwnRow);
                assert!(
                    rows.iter().all(|row| display_width(row) <= width),
                    "{width}: {rows:?}"
                );
                assert_eq!(read_back(&rows, width), text, "{width}: {rows:?}");
                let beside = wrap_exact(&clean(&exact(&text)), width, Long::BesideTheLast);
                assert_eq!(read_back(&beside, width), text, "{width}: {beside:?}");
            }
        }
    }

    #[test]
    fn a_word_longer_than_any_count_of_cells_wraps_and_adds_up() {
        for word in ["x".repeat(70_000), "한".repeat(35_000)] {
            let text = format!("echo {word} | base64 -d");
            assert!(display_width(&word) > 200);
            let all = display_width(&word) + display_width(&text) + display_width(&word);
            assert!(all > 200, "widths add up");
            for width in [1, 2, 80, u16::MAX] {
                let joined: String = wrap_words(&text, width).concat();
                assert_eq!(joined.replace(' ', ""), text.replace(' ', ""), "{width}");
            }
        }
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
