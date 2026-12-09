//! The composer: a multi-line input that knows what a wide character costs.
//!
//! The text is always NFC (a macOS file name pasted in is NFD, and composed input arrives in pieces), the caret is
//! always on a grapheme boundary, a paste is one edit, and the caret's place on screen is computed from display widths
//! so the terminal's own cursor can sit exactly there; that is what lets an input method draw its preedit text in the
//! right place for Korean and other composed input.

use crate::msg::{Key, KeyCode};
use crate::width::grapheme_width;
use std::collections::VecDeque;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Columns the prompt glyph takes (`› `).
pub(crate) const PROMPT_WIDTH: u16 = 2;
const HISTORY_LIMIT: usize = 200;

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The text or the caret changed.
    Edited,
    /// The key asks to send the text; the caller decides whether it may.
    SubmitRequested,
    /// The composer does not use this key.
    Ignored,
}

/// One row of the composer as drawn: a byte range of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisualRow {
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Whether the row ends its logical line (a newline or the end of the text follows).
    pub(crate) ends_line: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Composer {
    text: String,
    /// A byte offset on a grapheme boundary.
    cursor: usize,
    history: VecDeque<String>,
    browsing: Option<usize>,
    draft: String,
}

fn normalise(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\t' => out.push_str("    "),
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

impl Composer {
    #[cfg(test)]
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.browsing = None;
    }

    /// Inserts text at the caret as one edit: line endings become `\n`, control characters are dropped, the text
    /// before the caret is put in NFC again so a combining mark typed after its base joins it.
    pub(crate) fn insert(&mut self, text: &str) {
        let inserted = normalise(text);
        if inserted.is_empty() {
            return;
        }
        let after = self.text.split_off(self.cursor);
        self.text.push_str(&inserted);
        let composed: String = self.text.nfc().collect();
        self.cursor = composed.len();
        self.text = composed;
        self.text.push_str(&after);
        self.browsing = None;
    }

    /// Takes the text to send, remembers it in the history and clears the composer. `None` when there is nothing but
    /// white space.
    pub(crate) fn take_submit(&mut self) -> Option<String> {
        if self.text.trim().is_empty() {
            return None;
        }
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.browsing = None;
        if self.history.back() != Some(&text) {
            self.history.push_back(text.clone());
            if self.history.len() > HISTORY_LIMIT {
                self.history.pop_front();
            }
        }
        Some(text)
    }

    fn prev_boundary(&self, at: usize) -> usize {
        self.text
            .get(..at)
            .and_then(|head| head.grapheme_indices(true).next_back())
            .map_or(0, |(start, _)| start)
    }

    fn next_boundary(&self, at: usize) -> usize {
        self.text
            .get(at..)
            .and_then(|tail| tail.graphemes(true).next())
            .map_or(at, |g| at + g.len())
    }

    fn line_start(&self, at: usize) -> usize {
        self.text
            .get(..at)
            .and_then(|head| head.rfind('\n'))
            .map_or(0, |i| i + 1)
    }

    fn line_end(&self, at: usize) -> usize {
        self.text
            .get(at..)
            .and_then(|tail| tail.find('\n'))
            .map_or(self.text.len(), |i| at + i)
    }

    fn word_left(&self, at: usize) -> usize {
        let head = self.text.get(..at).unwrap_or("");
        let trimmed = head.trim_end_matches(char::is_whitespace);
        trimmed.rfind(char::is_whitespace).map_or(0, |i| i + 1)
    }

    fn remove(&mut self, from: usize, to: usize) {
        if from < to && to <= self.text.len() {
            self.text.replace_range(from..to, "");
            self.cursor = from;
            self.browsing = None;
        }
    }

    /// The composer's rows at `width` columns (prompt excluded by the caller): hard-wrapped by display width, one
    /// column kept free so the caret at the end of a full row has a cell.
    pub(crate) fn rows(&self, width: u16) -> Vec<VisualRow> {
        let avail = width.saturating_sub(PROMPT_WIDTH).saturating_sub(1).max(1);
        let mut rows = Vec::new();
        let mut offset = 0usize;
        for logical in self.text.split('\n') {
            let mut start = offset;
            let mut used = 0u16;
            for (index, grapheme) in logical.grapheme_indices(true) {
                let w = grapheme_width(grapheme);
                if used + w > avail && used > 0 {
                    rows.push(VisualRow {
                        start,
                        end: offset + index,
                        ends_line: false,
                    });
                    start = offset + index;
                    used = 0;
                }
                used += w;
            }
            rows.push(VisualRow {
                start,
                end: offset + logical.len(),
                ends_line: true,
            });
            offset += logical.len() + 1;
        }
        rows
    }

    fn col_in(&self, row: &VisualRow, until: usize) -> u16 {
        self.text
            .get(row.start..until)
            .unwrap_or("")
            .graphemes(true)
            .fold(0u16, |sum, g| sum + grapheme_width(g))
    }

    /// The caret as (column within the text area, row) among `rows(width)`.
    pub(crate) fn caret(&self, width: u16) -> (u16, usize) {
        let rows = self.rows(width);
        for (index, row) in rows.iter().enumerate() {
            if self.cursor < row.end || (self.cursor == row.end && row.ends_line) {
                return (self.col_in(row, self.cursor), index);
            }
        }
        (0, rows.len().saturating_sub(1))
    }

    fn move_vertical(&mut self, width: u16, down: bool) -> bool {
        let rows = self.rows(width);
        let (col, index) = self.caret(width);
        let target = if down {
            index + 1
        } else {
            index.wrapping_sub(1)
        };
        let Some(row) = rows.get(target) else {
            return false;
        };
        let mut used = 0u16;
        let mut at = row.start;
        for (i, g) in self
            .text
            .get(row.start..row.end)
            .unwrap_or("")
            .grapheme_indices(true)
        {
            let w = grapheme_width(g);
            if used + w > col {
                break;
            }
            used += w;
            at = row.start + i + g.len();
        }
        self.cursor = at;
        true
    }

    fn history_step(&mut self, older: bool) -> bool {
        let next = match (self.browsing, older) {
            (None, true) => self.history.len().checked_sub(1),
            (Some(i), true) => i.checked_sub(1),
            (Some(i), false) if i + 1 < self.history.len() => Some(i + 1),
            (Some(_), false) => None,
            (None, false) => return false,
        };
        if older && next.is_none() {
            return false;
        }
        if self.browsing.is_none() {
            self.draft = std::mem::take(&mut self.text);
        }
        self.browsing = next;
        self.text = match next {
            Some(i) => self.history.get(i).cloned().unwrap_or_default(),
            None => std::mem::take(&mut self.draft),
        };
        self.cursor = self.text.len();
        true
    }

    /// Applies a key. `width` is the composer's width in columns, for the vertical moves.
    pub(crate) fn on_key(&mut self, key: Key, width: u16) -> Outcome {
        let mods = key.mods;
        match key.code {
            KeyCode::Char(c) if !mods.ctrl && !mods.alt => {
                let mut buf = [0u8; 4];
                self.insert(c.encode_utf8(&mut buf));
                Outcome::Edited
            }
            KeyCode::Char('j') if mods.ctrl => {
                self.insert("\n");
                Outcome::Edited
            }
            KeyCode::Char('a') if mods.ctrl => self.set_cursor(self.line_start(self.cursor)),
            KeyCode::Char('e') if mods.ctrl => self.set_cursor(self.line_end(self.cursor)),
            KeyCode::Char('b') if mods.alt => self.set_cursor(self.word_left(self.cursor)),
            KeyCode::Char('f') if mods.alt => {
                let tail = self.text.get(self.cursor..).unwrap_or("");
                let skipped = tail.len() - tail.trim_start_matches(char::is_whitespace).len();
                let word = tail
                    .get(skipped..)
                    .unwrap_or("")
                    .find(char::is_whitespace)
                    .unwrap_or(tail.len() - skipped);
                self.set_cursor(self.cursor + skipped + word)
            }
            KeyCode::Char('u') if mods.ctrl => {
                self.remove(self.line_start(self.cursor), self.cursor);
                Outcome::Edited
            }
            KeyCode::Char('k') if mods.ctrl => {
                self.remove(self.cursor, self.line_end(self.cursor));
                Outcome::Edited
            }
            KeyCode::Char('w') if mods.ctrl => {
                self.remove(self.word_left(self.cursor), self.cursor);
                Outcome::Edited
            }
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Esc
            | KeyCode::PageUp
            | KeyCode::PageDown => Outcome::Ignored,
            KeyCode::Enter if mods.shift || mods.alt => {
                self.insert("\n");
                Outcome::Edited
            }
            KeyCode::Enter => Outcome::SubmitRequested,
            KeyCode::Backspace => {
                self.remove(self.prev_boundary(self.cursor), self.cursor);
                Outcome::Edited
            }
            KeyCode::Delete => {
                self.remove(self.cursor, self.next_boundary(self.cursor));
                Outcome::Edited
            }
            KeyCode::Left => self.set_cursor(self.prev_boundary(self.cursor)),
            KeyCode::Right => self.set_cursor(self.next_boundary(self.cursor)),
            KeyCode::Home => self.set_cursor(self.line_start(self.cursor)),
            KeyCode::End => self.set_cursor(self.line_end(self.cursor)),
            KeyCode::Up => {
                if self.move_vertical(width, false) || self.history_step(true) {
                    Outcome::Edited
                } else {
                    Outcome::Ignored
                }
            }
            KeyCode::Down => {
                if self.move_vertical(width, true) || self.history_step(false) {
                    Outcome::Edited
                } else {
                    Outcome::Ignored
                }
            }
        }
    }

    fn set_cursor(&mut self, at: usize) -> Outcome {
        self.cursor = at.min(self.text.len());
        Outcome::Edited
    }

    /// The text of one row.
    pub(crate) fn row_text(&self, row: &VisualRow) -> &str {
        self.text.get(row.start..row.end).unwrap_or("")
    }

    #[cfg(test)]
    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(composer: &mut Composer, text: &str) {
        for c in text.chars() {
            composer.on_key(Key::char(c), 40);
        }
    }

    #[test]
    fn typing_wide_and_combining_input() {
        let mut c = Composer::default();
        typed(&mut c, "한글 e");
        c.on_key(Key::char('\u{301}'), 40);
        assert_eq!(
            c.text(),
            "한글 é",
            "a combining accent typed after its base composes into one character"
        );
        assert_eq!(
            c.caret(40),
            (6, 0),
            "two syllables (4), a space (1) and a letter (1) put the caret at column 6"
        );
        c.on_key(Key::plain(KeyCode::Backspace), 40);
        assert_eq!(
            c.text(),
            "한글 ",
            "backspace removes the whole composed character"
        );
    }

    #[test]
    fn paste_is_one_edit_and_normalised() {
        let mut c = Composer::default();
        c.insert("a\r\nb\tc\u{1b}[31m\u{1112}\u{1161}\u{11ab}");
        assert_eq!(
            c.text(),
            "a\nb    c[31m한",
            "CRLF is a newline, a tab is spaces, ESC is dropped, NFD Hangul composes"
        );
        assert_eq!(
            c.cursor(),
            c.text().len(),
            "the caret ends after the pasted text"
        );
    }

    #[test]
    fn caret_moves_by_grapheme_and_stays_on_a_boundary() {
        let mut c = Composer::default();
        c.insert("a한e\u{301}b");
        c.on_key(Key::plain(KeyCode::Left), 40);
        c.on_key(Key::plain(KeyCode::Left), 40);
        assert_eq!(
            &c.text()[c.cursor()..],
            "éb",
            "two lefts skip 'b' and the accented e as one unit"
        );
        c.on_key(Key::plain(KeyCode::Right), 40);
        assert_eq!(
            &c.text()[c.cursor()..],
            "b",
            "right steps over the accented e whole"
        );
    }

    #[test]
    fn a_cluster_with_no_precomposed_form_is_one_step() {
        // "q" with an acute accent has no single code point, so NFC leaves two scalars: one grapheme, one keypress.
        let mut c = Composer::default();
        c.insert("aq\u{301}b");
        c.on_key(Key::plain(KeyCode::Left), 40);
        c.on_key(Key::plain(KeyCode::Left), 40);
        assert_eq!(
            &c.text()[c.cursor()..],
            "q\u{301}b",
            "left steps over the whole cluster, not into it"
        );
        c.on_key(Key::plain(KeyCode::Right), 40);
        c.on_key(Key::plain(KeyCode::Backspace), 40);
        assert_eq!(c.text(), "ab", "backspace removes the cluster whole");
    }

    #[test]
    fn rows_wrap_by_width_and_never_split_a_wide_character() {
        let mut c = Composer::default();
        c.insert("한글한글한글");
        let rows = c.rows(2 + 6);
        let texts: Vec<&str> = rows.iter().map(|r| c.row_text(r)).collect();
        assert_eq!(
            texts,
            ["한글", "한글", "한글"],
            "five usable columns hold two syllables a row (one column stays free for the caret)"
        );
        assert_eq!(
            c.caret(8),
            (4, 2),
            "the caret after the last syllable is at column 4 of the third row"
        );
    }

    #[test]
    fn vertical_moves_keep_the_display_column() {
        let mut c = Composer::default();
        c.insert("abcdef\n한글");
        c.on_key(Key::plain(KeyCode::Up), 40);
        c.on_key(Key::plain(KeyCode::End), 40);
        c.on_key(Key::plain(KeyCode::Down), 40);
        assert_eq!(
            c.caret(40),
            (4, 1),
            "from the end of a six-column line, the caret lands after the two syllables"
        );
        c.on_key(Key::plain(KeyCode::Up), 40);
        assert_eq!(c.caret(40), (4, 0), "and goes back up to column 4");
    }

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let mut c = Composer::default();
        for text in ["one", "two"] {
            c.insert(text);
            assert_eq!(
                c.take_submit().as_deref(),
                Some(text),
                "a sent text comes back whole"
            );
        }
        c.insert("dra");
        c.on_key(Key::plain(KeyCode::Up), 40);
        assert_eq!(
            c.text(),
            "two",
            "up on the first row recalls the newest entry"
        );
        c.on_key(Key::plain(KeyCode::Up), 40);
        assert_eq!(c.text(), "one", "and then the older one");
        c.on_key(Key::plain(KeyCode::Down), 40);
        c.on_key(Key::plain(KeyCode::Down), 40);
        assert_eq!(
            c.text(),
            "dra",
            "walking past the newest restores what was being typed"
        );
    }

    #[test]
    fn enter_requests_a_send_and_shift_enter_adds_a_line() {
        let mut c = Composer::default();
        typed(&mut c, "a");
        assert_eq!(
            c.on_key(Key::plain(KeyCode::Enter), 40),
            Outcome::SubmitRequested,
            "enter asks to send"
        );
        let shifted = Key {
            code: KeyCode::Enter,
            mods: crate::msg::Mods {
                shift: true,
                ctrl: false,
                alt: false,
            },
        };
        assert_eq!(c.on_key(shifted, 40), Outcome::Edited, "shift-enter edits");
        assert_eq!(c.text(), "a\n", "and adds a line break");
        assert_eq!(
            c.take_submit().as_deref(),
            Some("a\n"),
            "the text keeps its break"
        );
        assert_eq!(c.take_submit(), None, "an empty composer sends nothing");
    }

    #[test]
    fn alt_enter_and_control_j_add_a_line_where_shift_enter_cannot_be_told_apart() {
        let mut c = Composer::default();
        typed(&mut c, "a");
        let alt_enter = Key {
            code: KeyCode::Enter,
            mods: crate::msg::Mods {
                shift: false,
                ctrl: false,
                alt: true,
            },
        };
        assert_eq!(c.on_key(alt_enter, 40), Outcome::Edited, "alt-enter edits");
        typed(&mut c, "b");
        assert_eq!(
            c.on_key(Key::ctrl('j'), 40),
            Outcome::Edited,
            "so does ctrl-j"
        );
        assert_eq!(c.text(), "a\nb\n", "each adds one line break");
    }
}
