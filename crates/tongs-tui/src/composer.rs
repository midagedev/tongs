//! The composer: a multi-line input that knows what a wide character costs.
//!
//! The text is always NFC (a macOS file name pasted in is NFD, and composed input arrives in pieces), the caret is
//! always on a grapheme boundary, a paste is one edit, and the caret's place on screen is computed from display widths
//! so the terminal's own cursor can sit exactly there; that is what lets an input method draw its preedit text in the
//! right place for Korean and other composed input.

use crate::msg::{Key, KeyCode};
use crate::width::grapheme_width;
use std::collections::VecDeque;
use std::mem;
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

/// What a key is to the composer, as far as a host that holds keys back needs to know: whether it changes the text,
/// moves the caret, recalls an earlier text or asks to send. The composer's own key handling reads the same table (its private `Binding`), so the two
/// cannot disagree about a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyUse {
    /// It changes the text: a character, a new line, a deletion.
    Edits,
    /// It moves the caret and changes no text: Left, Right, Home, End, the line and word chords.
    Moves,
    /// Up and Down. They move a row where the text has one; where it has not they walk the prompt history, and Up on an
    /// empty composer takes back the message queued behind a running turn. Where the key lands decides, and a host that
    /// holds keys back does not know that, so it counts it as a key that may change the text.
    Recalls,
    /// It asks to send the text (Enter without Shift or Alt); the host decides whether it may.
    Sends,
}

/// The one table of the keys the composer binds: [`Binding::of`] is the only place a key is matched to what it does,
/// [`Composer::on_key`] applies a binding by an exhaustive match, and [`Binding::uses`] says what kind of key it is.
/// A binding added here must be handled and classified, or the crate does not compile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    /// A character, typed.
    Insert(char),
    /// A new line (Ctrl-J, Enter with Shift or Alt).
    NewLine,
    /// Enter: send.
    Submit,
    LineStart,
    LineEnd,
    WordLeft,
    WordRight,
    DeleteToLineStart,
    DeleteToLineEnd,
    DeleteWord,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
}

impl Binding {
    /// What `key` is bound to in the composer; `None` for a key it does not use (Esc, Tab, the pages, a chord it has
    /// no meaning for). The arms are read in order: a chord is matched before the plain key it shares a letter with.
    fn of(key: Key) -> Option<Binding> {
        let mods = key.mods;
        match key.code {
            KeyCode::Char(c) if !mods.ctrl && !mods.alt => Some(Binding::Insert(c)),
            KeyCode::Char('j') if mods.ctrl => Some(Binding::NewLine),
            KeyCode::Char('a') if mods.ctrl => Some(Binding::LineStart),
            KeyCode::Char('e') if mods.ctrl => Some(Binding::LineEnd),
            KeyCode::Char('b') if mods.alt => Some(Binding::WordLeft),
            KeyCode::Char('f') if mods.alt => Some(Binding::WordRight),
            KeyCode::Char('u') if mods.ctrl => Some(Binding::DeleteToLineStart),
            KeyCode::Char('k') if mods.ctrl => Some(Binding::DeleteToLineEnd),
            KeyCode::Char('w') if mods.ctrl => Some(Binding::DeleteWord),
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Esc
            | KeyCode::PageUp
            | KeyCode::PageDown => None,
            KeyCode::Enter if mods.shift || mods.alt => Some(Binding::NewLine),
            KeyCode::Enter => Some(Binding::Submit),
            KeyCode::Backspace => Some(Binding::Backspace),
            KeyCode::Delete => Some(Binding::Delete),
            KeyCode::Left => Some(Binding::Left),
            KeyCode::Right => Some(Binding::Right),
            KeyCode::Home => Some(Binding::LineStart),
            KeyCode::End => Some(Binding::LineEnd),
            KeyCode::Up => Some(Binding::Up),
            KeyCode::Down => Some(Binding::Down),
        }
    }

    /// What kind of key this binding is.
    const fn uses(self) -> KeyUse {
        match self {
            Binding::Insert(_)
            | Binding::NewLine
            | Binding::DeleteToLineStart
            | Binding::DeleteToLineEnd
            | Binding::DeleteWord
            | Binding::Backspace
            | Binding::Delete => KeyUse::Edits,
            Binding::LineStart
            | Binding::LineEnd
            | Binding::WordLeft
            | Binding::WordRight
            | Binding::Left
            | Binding::Right => KeyUse::Moves,
            Binding::Up | Binding::Down => KeyUse::Recalls,
            Binding::Submit => KeyUse::Sends,
        }
    }
}

/// What `key` does to a composer: `None` when the composer does not use it (a quit, Esc, the tree's Ctrl-T, a key the
/// chat itself takes). A host that holds keys back and gives them to the person as a draft asks this of each, so what
/// it replays is what the composer would have done with it.
#[must_use]
pub fn key_use(key: Key) -> Option<KeyUse> {
    Binding::of(key).map(Binding::uses)
}

/// Whether `key` is one that interrupts: Esc, and Ctrl-C. What it interrupts is the screen's to say
/// ([`crate::State::interrupts`]); this is only which keys they are, for a host that holds keys back and replays them.
#[must_use]
pub fn is_interrupt_key(key: Key) -> bool {
    key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.mods.ctrl)
}

/// Whether `key` asks for the person's editor: Ctrl-G. The one place that says which key it is: the UI binds it in the
/// composer ([`crate::Effect::OpenEditor`]), and a host that holds keys back drops it from what it replays, since an
/// editor opened from a screen the person did not see is not what they asked for.
#[must_use]
pub fn opens_editor(key: Key) -> bool {
    key.code == KeyCode::Char('g') && key.mods.ctrl && !key.mods.alt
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
    /// Whether the text is the person's own or an entry of the history, as recalled.
    recall: Recall,
}

/// Where the composer's text came from.
#[derive(Debug, Default)]
enum Recall {
    /// The person's own text.
    #[default]
    Typed,
    /// Entry `at` of the history, as recalled: the walk through the history is on. Any edit ends it.
    Recalled {
        /// The entry the text is, an index of the history.
        at: usize,
        /// What was typed when the walk began; walking past the newest entry brings it back.
        draft: String,
    },
}

/// Which way a step through the history goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    /// Toward the first entry sent.
    Older,
    /// Toward the last entry sent, and past it to the draft.
    Newer,
}

/// What a step through the history did.
#[derive(Debug)]
enum Stepped {
    /// There was nowhere to go: the text is as it was.
    Stayed(Recall),
    /// The text is another entry, or the draft again.
    Moved(Recall),
}

impl Recall {
    /// One step through `history` from here. A move leaves the text in `text`: the entry the step lands on, or the
    /// draft when it passes the newest; the first step takes what was typed and keeps it as the draft.
    fn step(self, way: Way, text: &mut String, history: &VecDeque<String>) -> Stepped {
        match (self, way) {
            (Recall::Typed, Way::Older) => {
                if let Some((at, entry)) = history.iter().enumerate().next_back() {
                    let draft = mem::replace(text, entry.clone());
                    Stepped::Moved(Recall::Recalled { at, draft })
                } else {
                    Stepped::Stayed(Recall::Typed)
                }
            }
            (Recall::Typed, Way::Newer) => Stepped::Stayed(Recall::Typed),
            (Recall::Recalled { at, draft }, Way::Older) => {
                if let Some(older) = at.checked_sub(1)
                    && let Some(entry) = history.get(older)
                {
                    text.clone_from(entry);
                    Stepped::Moved(Recall::Recalled { at: older, draft })
                } else {
                    Stepped::Stayed(Recall::Recalled { at, draft })
                }
            }
            (Recall::Recalled { at, draft }, Way::Newer) => {
                if let Some(entry) = history.get(at + 1) {
                    text.clone_from(entry);
                    Stepped::Moved(Recall::Recalled { at: at + 1, draft })
                } else {
                    *text = draft;
                    Stepped::Moved(Recall::Typed)
                }
            }
        }
    }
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
    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text as it stands.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.edited();
    }

    /// The text was changed by hand, sent or cleared: it is the person's own now, and the draft a walk through the
    /// history kept does not come back.
    fn edited(&mut self) {
        self.recall = Recall::Typed;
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
        self.edited();
    }

    /// The text Enter would use: what the composer holds, unless it is nothing but white space.
    pub(crate) fn submission(&self) -> Option<&str> {
        (!self.text.trim().is_empty()).then_some(self.text.as_str())
    }

    /// The text was used, and `line` is what the history remembers for it: the line that, typed into a plain composer,
    /// does again what this text did. They differ where the composer's text was not a line (a branch edit sends its
    /// text as it is, whatever a line of that text would mean). Returns the text.
    pub(crate) fn used_as(&mut self, line: String) -> String {
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.edited();
        if self.history.back() != Some(&line) {
            self.history.push_back(line);
            if self.history.len() > HISTORY_LIMIT {
                self.history.pop_front();
            }
        }
        text
    }

    /// The text was refused: it stays exactly as typed, the caret at its end, and it is not in the history (it was
    /// not sent). A walk through the history is not ended: the text is still the entry it was.
    pub(crate) fn kept(&mut self) {
        self.cursor = self.text.len();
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
            self.edited();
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

    fn history_step(&mut self, way: Way) -> bool {
        match mem::take(&mut self.recall).step(way, &mut self.text, &self.history) {
            Stepped::Stayed(recall) => {
                self.recall = recall;
                false
            }
            Stepped::Moved(recall) => {
                self.recall = recall;
                self.cursor = self.text.len();
                true
            }
        }
    }

    /// Applies a key. `width` is the composer's width in columns, for the vertical moves.
    pub(crate) fn on_key(&mut self, key: Key, width: u16) -> Outcome {
        match Binding::of(key) {
            Some(binding) => self.bound(binding, width),
            None => Outcome::Ignored,
        }
    }

    /// Does what `binding` says to the text and the caret.
    fn bound(&mut self, binding: Binding, width: u16) -> Outcome {
        match binding {
            Binding::Insert(c) => {
                let mut buf = [0u8; 4];
                self.insert(c.encode_utf8(&mut buf));
                Outcome::Edited
            }
            Binding::NewLine => {
                self.insert("\n");
                Outcome::Edited
            }
            Binding::Submit => Outcome::SubmitRequested,
            Binding::LineStart => self.set_cursor(self.line_start(self.cursor)),
            Binding::LineEnd => self.set_cursor(self.line_end(self.cursor)),
            Binding::WordLeft => self.set_cursor(self.word_left(self.cursor)),
            Binding::WordRight => {
                let tail = self.text.get(self.cursor..).unwrap_or("");
                let skipped = tail.len() - tail.trim_start_matches(char::is_whitespace).len();
                let word = tail
                    .get(skipped..)
                    .unwrap_or("")
                    .find(char::is_whitespace)
                    .unwrap_or(tail.len() - skipped);
                self.set_cursor(self.cursor + skipped + word)
            }
            Binding::DeleteToLineStart => {
                self.remove(self.line_start(self.cursor), self.cursor);
                Outcome::Edited
            }
            Binding::DeleteToLineEnd => {
                self.remove(self.cursor, self.line_end(self.cursor));
                Outcome::Edited
            }
            Binding::DeleteWord => {
                self.remove(self.word_left(self.cursor), self.cursor);
                Outcome::Edited
            }
            Binding::Backspace => {
                self.remove(self.prev_boundary(self.cursor), self.cursor);
                Outcome::Edited
            }
            Binding::Delete => {
                self.remove(self.cursor, self.next_boundary(self.cursor));
                Outcome::Edited
            }
            Binding::Left => self.set_cursor(self.prev_boundary(self.cursor)),
            Binding::Right => self.set_cursor(self.next_boundary(self.cursor)),
            Binding::Up => {
                if self.move_vertical(width, false) || self.history_step(Way::Older) {
                    Outcome::Edited
                } else {
                    Outcome::Ignored
                }
            }
            Binding::Down => {
                if self.move_vertical(width, true) || self.history_step(Way::Newer) {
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
}

#[cfg(test)]
mod tests {

    // The tests' shorthands for what the state does in two steps: it says what the history remembers for each use
    // ([`Composer::used_as`]) and takes a text only once it has sent it.
    impl Composer {
        /// The text was used (sent, queued or run as a command) as the line it is: remembered, and the composer empties.
        fn used(&mut self) -> String {
            let line = self.text.clone();
            self.used_as(line)
        }

        /// Takes the text to send, remembers it in the history and clears the composer. `None` when there is nothing
        /// but white space.
        fn take_submit(&mut self) -> Option<String> {
            self.submission().is_some().then(|| self.used())
        }
    }
    use super::*;
    use crate::testutil::Lcg;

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
            c.text, "한글 é",
            "a combining accent typed after its base composes into one character"
        );
        assert_eq!(
            c.caret(40),
            (6, 0),
            "two syllables (4), a space (1) and a letter (1) put the caret at column 6"
        );
        c.on_key(Key::plain(KeyCode::Backspace), 40);
        assert_eq!(
            c.text, "한글 ",
            "backspace removes the whole composed character"
        );
    }

    #[test]
    fn paste_is_one_edit_and_normalised() {
        let mut c = Composer::default();
        c.insert("a\r\nb\tc\u{1b}[31m\u{1112}\u{1161}\u{11ab}");
        assert_eq!(
            c.text, "a\nb    c[31m한",
            "CRLF is a newline, a tab is spaces, ESC is dropped, NFD Hangul composes"
        );
        assert_eq!(
            c.cursor,
            c.text.len(),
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
            &c.text[c.cursor..],
            "éb",
            "two lefts skip 'b' and the accented e as one unit"
        );
        c.on_key(Key::plain(KeyCode::Right), 40);
        assert_eq!(
            &c.text[c.cursor..],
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
            &c.text[c.cursor..],
            "q\u{301}b",
            "left steps over the whole cluster, not into it"
        );
        c.on_key(Key::plain(KeyCode::Right), 40);
        c.on_key(Key::plain(KeyCode::Backspace), 40);
        assert_eq!(c.text, "ab", "backspace removes the cluster whole");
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
            c.text, "two",
            "up on the first row recalls the newest entry"
        );
        c.on_key(Key::plain(KeyCode::Up), 40);
        assert_eq!(c.text, "one", "and then the older one");
        c.on_key(Key::plain(KeyCode::Down), 40);
        c.on_key(Key::plain(KeyCode::Down), 40);
        assert_eq!(
            c.text, "dra",
            "walking past the newest restores what was being typed"
        );
    }

    /// A composer that has sent `entries` in order.
    fn sent(entries: &[&str]) -> Composer {
        let mut c = Composer::default();
        for entry in entries {
            c.insert(entry);
            c.take_submit();
        }
        c
    }

    fn press(c: &mut Composer, code: KeyCode) -> Outcome {
        c.on_key(Key::plain(code), 40)
    }

    #[test]
    fn an_edit_ends_the_walk_and_the_draft_it_began_with_is_gone() {
        let mut c = sent(&["one", "two"]);
        typed(&mut c, "dra");
        press(&mut c, KeyCode::Up);
        typed(&mut c, "x");
        assert_eq!(
            c.text, "twox",
            "the person edits the entry that was recalled"
        );
        assert!(
            matches!(c.recall, Recall::Typed),
            "an edit makes the text the person's own: {:?}",
            c.recall
        );
        assert_eq!(
            press(&mut c, KeyCode::Down),
            Outcome::Ignored,
            "with no walk on there is nothing newer to go to"
        );
        press(&mut c, KeyCode::Up);
        assert_eq!(c.text, "two", "a new walk starts at the newest entry again");
        press(&mut c, KeyCode::Down);
        assert_eq!(
            c.text, "twox",
            "and walking past it brings back what was typed when this walk began, not the first draft"
        );
    }

    #[test]
    fn clearing_and_sending_end_the_walk_too() {
        let mut c = sent(&["one", "two"]);
        typed(&mut c, "dra");
        press(&mut c, KeyCode::Up);
        c.clear();
        assert!(
            matches!(c.recall, Recall::Typed) && c.is_empty(),
            "clear empties the composer and ends the walk: {:?}",
            c.recall
        );
        press(&mut c, KeyCode::Up);
        press(&mut c, KeyCode::Down);
        assert_eq!(
            c.text, "",
            "the draft of the walk that clear ended does not come back"
        );
        press(&mut c, KeyCode::Up);
        assert_eq!(
            c.take_submit().as_deref(),
            Some("two"),
            "a recalled entry can be sent as it is"
        );
        assert!(
            matches!(c.recall, Recall::Typed),
            "and sending it ends the walk: {:?}",
            c.recall
        );
    }

    #[test]
    fn a_walk_and_an_edit_in_either_order() {
        let mut walk_first = sent(&["one", "two"]);
        typed(&mut walk_first, "dra");
        press(&mut walk_first, KeyCode::Up);
        typed(&mut walk_first, "x");
        assert!(
            matches!(walk_first.recall, Recall::Typed) && walk_first.text == "twox",
            "walk then edit: the recalled entry, edited, is the person's own text: {:?} {:?}",
            walk_first.text,
            walk_first.recall
        );
        let mut edit_first = sent(&["one", "two"]);
        typed(&mut edit_first, "dra");
        typed(&mut edit_first, "x");
        press(&mut edit_first, KeyCode::Up);
        assert_eq!(
            edit_first.text, "two",
            "edit then walk: the walk begins at the newest entry"
        );
        press(&mut edit_first, KeyCode::Down);
        assert_eq!(
            edit_first.text, "drax",
            "and the draft it keeps is the text as edited when the walk began"
        );
    }

    #[test]
    fn a_walk_and_a_clear_in_either_order() {
        let mut walk_first = sent(&["one", "two"]);
        typed(&mut walk_first, "dra");
        press(&mut walk_first, KeyCode::Up);
        walk_first.clear();
        assert!(
            walk_first.is_empty() && matches!(walk_first.recall, Recall::Typed),
            "walk then clear: empty, and not walking: {:?}",
            walk_first.recall
        );
        let mut clear_first = sent(&["one", "two"]);
        typed(&mut clear_first, "dra");
        clear_first.clear();
        press(&mut clear_first, KeyCode::Up);
        assert_eq!(
            clear_first.text, "two",
            "clear then walk: the walk begins at the newest entry"
        );
        press(&mut clear_first, KeyCode::Down);
        assert_eq!(
            clear_first.text, "",
            "and the draft it keeps is the empty text that was there when it began"
        );
    }

    #[test]
    fn a_walk_and_a_send_in_either_order() {
        let mut walk_first = sent(&["one", "two"]);
        press(&mut walk_first, KeyCode::Up);
        assert_eq!(
            walk_first.take_submit().as_deref(),
            Some("two"),
            "walk then send: the recalled entry goes as it is"
        );
        assert_eq!(
            (walk_first.history.len(), walk_first.is_empty()),
            (2, true),
            "it is already the newest entry, so the history keeps its length, and the composer is empty"
        );
        let mut send_first = sent(&["one", "two"]);
        typed(&mut send_first, "dra");
        send_first.take_submit();
        press(&mut send_first, KeyCode::Up);
        assert_eq!(
            send_first.text, "dra",
            "send then walk: what was just sent is the newest entry"
        );
        press(&mut send_first, KeyCode::Down);
        assert_eq!(
            send_first.text, "",
            "and the draft the walk kept is the empty composer it began from"
        );
    }

    #[test]
    fn a_walk_stops_at_the_oldest_entry_and_an_empty_history_has_none() {
        let mut empty = Composer::default();
        assert_eq!(
            press(&mut empty, KeyCode::Up),
            Outcome::Ignored,
            "no history, no walk"
        );
        let mut c = sent(&["one", "two"]);
        press(&mut c, KeyCode::Up);
        press(&mut c, KeyCode::Up);
        assert_eq!(c.text, "one", "two steps back reach the oldest entry");
        assert_eq!(
            press(&mut c, KeyCode::Up),
            Outcome::Ignored,
            "and one more has nowhere to go"
        );
        assert_eq!(c.text, "one", "the text stays the oldest entry");
    }

    #[test]
    fn the_history_keeps_the_newest_entries_and_a_walk_reaches_the_oldest_kept() {
        let mut c = Composer::default();
        for i in 0..HISTORY_LIMIT + 5 {
            c.insert(&format!("m{i}"));
            c.take_submit();
        }
        assert_eq!(
            c.history.len(),
            HISTORY_LIMIT,
            "the history holds its limit and no more"
        );
        for _ in 0..HISTORY_LIMIT + 50 {
            press(&mut c, KeyCode::Up);
        }
        assert_eq!(
            c.text, "m5",
            "the five oldest were dropped, so the walk ends at the sixth"
        );
    }

    #[test]
    fn a_recalled_text_is_its_entry_whatever_keys_came_before() {
        for seed in 0..40u64 {
            let mut rng = Lcg(seed + 1);
            let mut c = Composer::default();
            for step in 0..900 {
                match rng.below(9) {
                    0 => typed(&mut c, "a"),
                    1 => {
                        press(&mut c, KeyCode::Backspace);
                    }
                    2 | 3 => {
                        press(&mut c, KeyCode::Up);
                    }
                    4 | 5 => {
                        press(&mut c, KeyCode::Down);
                    }
                    6 => {
                        press(&mut c, KeyCode::Left);
                    }
                    7 => {
                        c.insert(&format!("m{step}"));
                        c.take_submit();
                    }
                    _ => c.clear(),
                }
                if let Recall::Recalled { at, .. } = &c.recall {
                    assert_eq!(
                        c.history.get(*at),
                        Some(&c.text),
                        "seed {seed} step {step}: a text that is still as recalled is entry {at} of the history"
                    );
                }
            }
        }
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
        assert_eq!(c.text, "a\n", "and adds a line break");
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
        assert_eq!(c.text, "a\nb\n", "each adds one line break");
    }
}
