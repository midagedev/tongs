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
/// The most prompts the composer's history holds: this chat's and the earlier chats' of the project that the host
/// read, the oldest dropped first.
// PIN(2026-12-11): design value; a thousand prompts of a project reach back weeks of use, and a search over them is
// a scan of a few hundred kilobytes of text. The host reads at most this many from its file.
pub const HISTORY_LIMIT: usize = 1000;

/// Maximum undo snapshots kept per composer draft.
const UNDO_LIMIT: usize = 64;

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
    Undo,
    Redo,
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
            KeyCode::Char('z' | '_') if mods.ctrl && !mods.alt => Some(Binding::Undo),
            KeyCode::Char('z') if mods.alt && !mods.ctrl => Some(Binding::Redo),
            KeyCode::Char(_)
            | KeyCode::Tab
            | KeyCode::Esc
            | KeyCode::PageUp
            | KeyCode::PageDown => None,
            KeyCode::Enter if mods.shift || mods.alt => Some(Binding::NewLine),
            KeyCode::Enter => Some(Binding::Submit),
            KeyCode::Backspace if mods.alt => Some(Binding::DeleteWord),
            KeyCode::Backspace => Some(Binding::Backspace),
            KeyCode::Delete => Some(Binding::Delete),
            KeyCode::Left if mods.ctrl || mods.alt => Some(Binding::WordLeft),
            KeyCode::Right if mods.ctrl || mods.alt => Some(Binding::WordRight),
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
            | Binding::Delete
            | Binding::Undo
            | Binding::Redo => KeyUse::Edits,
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

/// The composer's text, caret and history.
///
/// A search through the history (Ctrl-R) shows an entry in the composer's text while the draft waits in the search. The
/// methods the host calls to change the text (`clear`, `insert`, `replace`, `used_as`, `kept`) each begin by ending
/// the search the way Esc ends it ([`Composer::end_search`]), so none of them can act on a match as if it were the
/// draft, and the draft is never lost to them. The keys go through [`Composer::on_key`], which hands them to the search
/// while one is open.
#[derive(Debug, Default)]
pub(crate) struct Composer {
    text: String,
    /// A byte offset on a grapheme boundary.
    cursor: usize,
    history: VecDeque<String>,
    /// Whether the text is the person's own or an entry of the history, as recalled.
    recall: Recall,
    /// Bounded undo/redo edit history and word-coalescing state machine for the current draft.
    edits: EditHistory,
}

/// Coalescing phase of [`EditHistory`]: contiguous non-whitespace character insertions share one undo entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Coalesce {
    #[default]
    Idle,
    Word,
}

/// How an insertion records itself in [`EditHistory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InsertRecord {
    /// Snapshot was already recorded by the caller (e.g. compound `replace`).
    AlreadyRecorded,
    /// Discrete edit (paste, newline, whitespace) starting a fresh undo entry.
    Discrete,
    /// Single non-whitespace character eligible to coalesce with the current word entry.
    WordChar,
}

/// Bounded undo/redo state machine owning `undo`, `redo`, and `coalesce` together behind total transitions.
#[derive(Debug, Default)]
struct EditHistory {
    undo: Vec<(String, usize)>,
    redo: Vec<(String, usize)>,
    coalesce: Coalesce,
}

impl EditHistory {
    fn record(&mut self, text: &str, cursor: usize, kind: InsertRecord) {
        let coalesce_next = match kind {
            InsertRecord::AlreadyRecorded => return,
            InsertRecord::Discrete => Coalesce::Idle,
            InsertRecord::WordChar => Coalesce::Word,
        };
        self.redo.clear();
        if coalesce_next == Coalesce::Word && self.coalesce == Coalesce::Word {
            return;
        }
        if self.undo.len() >= UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((text.to_owned(), cursor));
        self.coalesce = coalesce_next;
    }

    fn undo(&mut self, text: &mut String, cursor: &mut usize) -> Outcome {
        let Some((prev_text, prev_cursor)) = self.undo.pop() else {
            return Outcome::Ignored;
        };
        if self.redo.len() >= UNDO_LIMIT {
            self.redo.remove(0);
        }
        self.redo.push((mem::replace(text, prev_text), *cursor));
        *cursor = prev_cursor.min(text.len());
        self.coalesce = Coalesce::Idle;
        Outcome::Edited
    }

    fn redo(&mut self, text: &mut String, cursor: &mut usize) -> Outcome {
        let Some((next_text, next_cursor)) = self.redo.pop() else {
            return Outcome::Ignored;
        };
        if self.undo.len() >= UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.undo.push((mem::replace(text, next_text), *cursor));
        *cursor = next_cursor.min(text.len());
        self.coalesce = Coalesce::Idle;
        Outcome::Edited
    }

    fn break_coalesce(&mut self) {
        self.coalesce = Coalesce::Idle;
    }

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.coalesce = Coalesce::Idle;
    }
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
        /// What was typed when the walk began; walking past the newest entry brings it back, caret and all.
        draft: Draft,
    },
    /// An incremental search through the history is open (Ctrl-R): the text is the entry found, or what it was when the
    /// search began.
    Searching(Box<Search>),
}

/// What was typed when a walk through the history began: the text and where its caret stood.
#[derive(Debug)]
struct Draft {
    text: String,
    /// A byte offset of `text`, on a grapheme boundary: it was the composer's caret when the walk began.
    cursor: usize,
}

/// How the composer rested before a search began, which a search that is left puts back exactly: the text, the caret and
/// the walk through the history. A search never begins inside another, so there is no third case.
#[derive(Debug)]
enum Walk {
    /// The person's own text.
    Typed,
    /// An entry of the history, with the draft the walk began from.
    Recalled {
        /// The entry.
        at: usize,
        /// The draft.
        draft: Draft,
    },
}

impl From<Walk> for Recall {
    fn from(walk: Walk) -> Recall {
        match walk {
            Walk::Typed => Recall::Typed,
            Walk::Recalled { at, draft } => Recall::Recalled { at, draft },
        }
    }
}

/// What the composer held when a search began.
#[derive(Debug)]
struct Before {
    text: String,
    cursor: usize,
    walk: Walk,
}

impl Before {
    /// The draft a walk that starts from here returns to: the text and its caret, or the draft the walk it began in kept.
    fn into_draft(self) -> Draft {
        match self.walk {
            Walk::Typed => Draft {
                text: self.text,
                cursor: self.cursor,
            },
            Walk::Recalled { draft, .. } => draft,
        }
    }
}

/// Where an open search stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    /// Nothing is typed to search for: the text is what it was.
    Asking,
    /// No entry holds the query: the text is what it was.
    Missing,
    /// The entry `at` is the match shown.
    At(usize),
}

/// An incremental search through the history.
#[derive(Debug)]
struct Search {
    /// What is searched for, as typed.
    query: String,
    /// Where it stands.
    found: Found,
    /// What the composer held when it began.
    before: Before,
}

/// What the row under the composer says of an open search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Position {
    /// Nothing is typed yet.
    Asking,
    /// No entry holds the query.
    Missing,
    /// The `nth` match from the newest, among `of`.
    At {
        /// Its place, from 1.
        nth: usize,
        /// How many entries hold the query.
        of: usize,
    },
}

/// An open search, for the view.
#[derive(Debug)]
pub(crate) struct SearchView<'a> {
    /// What is searched for.
    pub(crate) query: &'a str,
    /// Where it stands.
    pub(crate) position: Position,
}

/// Where the prompts of earlier chats stand: the host reads them once, at the chat's start, and the composer's Up and
/// Ctrl-R find them only once they have landed. The phase is what lets the screen say so when a key finds nothing yet.
///
/// The transitions are total: `reading` (the host began the read), `asked` (a key found nothing to recall while the
/// read was out), `read` and `failed` (the read ended).
///
/// | from / by | `reading` | `asked` | `read` | `failed` |
/// |---|---|---|---|---|
/// | `NotRead` | `Reading` | `NotRead` | `Read` | `Failed` |
/// | `Reading` | `Reading` | `Awaited` | `Read` | `Failed` |
/// | `Awaited` | `Awaited` | `Awaited` | `Read` | `Failed` |
/// | `Read` | `Read` | `Read` | `Read` | `Failed` |
/// | `Failed` | `Failed` | `Failed` | `Read` | `Failed` |
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Earlier {
    /// Nothing was asked of the host: the history is this chat's alone (it is off, or the host keeps none).
    #[default]
    NotRead,
    /// The host's read is out; the person has asked for nothing it would answer.
    Reading,
    /// The host's read is out, and a key found nothing to recall: the row says the prompts are being read. When the read
    /// lands the row goes and the composer is as it was: the key is not applied afterwards, so no text changes under a
    /// person who has gone on typing; they press the key again.
    Awaited,
    /// The read landed: the prompts are the composer's older history.
    Read,
    /// The read failed (a note says why): this chat's own prompts are recalled as ever.
    Failed,
}

impl Earlier {
    /// The host began the read.
    pub(crate) fn reading(self) -> Earlier {
        match self {
            Earlier::NotRead => Earlier::Reading,
            kept @ (Earlier::Reading | Earlier::Awaited | Earlier::Read | Earlier::Failed) => kept,
        }
    }

    /// A key found nothing to recall.
    pub(crate) fn asked(self) -> Earlier {
        match self {
            Earlier::Reading | Earlier::Awaited => Earlier::Awaited,
            kept @ (Earlier::NotRead | Earlier::Read | Earlier::Failed) => kept,
        }
    }

    /// The read landed, whatever the phase was: the prompts are in the history.
    pub(crate) fn read(self) -> Earlier {
        match self {
            Earlier::NotRead
            | Earlier::Reading
            | Earlier::Awaited
            | Earlier::Read
            | Earlier::Failed => Earlier::Read,
        }
    }

    /// The read failed, whatever the phase was.
    pub(crate) fn failed(self) -> Earlier {
        match self {
            Earlier::NotRead
            | Earlier::Reading
            | Earlier::Awaited
            | Earlier::Read
            | Earlier::Failed => Earlier::Failed,
        }
    }

    /// Whether the read is out: a key that finds nothing to recall now is answered by the row, not by silence.
    pub(crate) fn is_reading(self) -> bool {
        match self {
            Earlier::Reading | Earlier::Awaited => true,
            Earlier::NotRead | Earlier::Read | Earlier::Failed => false,
        }
    }

    /// Whether the row says the prompts are being read.
    pub(crate) fn is_awaited(self) -> bool {
        self == Earlier::Awaited
    }
}

/// What a key is to an open search.
enum SearchKey {
    /// Ctrl-R: the next older match.
    Older,
    /// A character: added to the query.
    Type(char),
    /// Backspace: the query's last character goes.
    Erase,
    /// Enter: take the match into the composer.
    Take,
    /// Esc, Ctrl-C: leave, the composer as it was.
    Leave,
    /// Anything else: the search does not use it.
    Other,
}

impl SearchKey {
    fn of(key: Key) -> SearchKey {
        let mods = key.mods;
        match key.code {
            KeyCode::Char('r') if mods.ctrl && !mods.alt => SearchKey::Older,
            KeyCode::Char('c') if mods.ctrl && !mods.alt => SearchKey::Leave,
            KeyCode::Char(c) if !mods.ctrl && !mods.alt => SearchKey::Type(c),
            KeyCode::Backspace => SearchKey::Erase,
            KeyCode::Enter if !mods.shift && !mods.alt => SearchKey::Take,
            KeyCode::Esc => SearchKey::Leave,
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => SearchKey::Other,
        }
    }
}

/// Whether a search began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Began {
    /// It is open.
    Searching,
    /// The history is empty: there is nothing to search, and the text is as it was.
    NothingToSearch,
}

/// Whether `used_as` added the line to the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pushed {
    /// The line is a new last entry.
    New,
    /// The last entry was already this line: the history is as it was.
    Repeat,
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
    /// The text is another entry: the caret goes to its end.
    Moved(Recall),
    /// The text is the draft again, with the caret where it stood when the walk began.
    Returned {
        /// The draft's caret.
        cursor: usize,
    },
}

impl Recall {
    /// One step through `history` from here. A move leaves the text in `text`: the entry the step lands on, or the
    /// draft when it passes the newest; the first step takes what was typed, with the caret `cursor` stood at, and keeps
    /// it as the draft.
    fn step(
        self,
        way: Way,
        text: &mut String,
        cursor: usize,
        history: &VecDeque<String>,
    ) -> Stepped {
        match (self, way) {
            (Recall::Typed, Way::Older) => {
                if let Some((at, entry)) = history.iter().enumerate().next_back() {
                    let draft = Draft {
                        text: mem::replace(text, entry.clone()),
                        cursor,
                    };
                    Stepped::Moved(Recall::Recalled { at, draft })
                } else {
                    Stepped::Stayed(Recall::Typed)
                }
            }
            (Recall::Typed, Way::Newer) => Stepped::Stayed(Recall::Typed),
            // A search takes its keys itself; a step asked of one leaves it open.
            (searching @ Recall::Searching(_), Way::Older | Way::Newer) => {
                Stepped::Stayed(searching)
            }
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
                    *text = draft.text;
                    Stepped::Returned {
                        cursor: draft.cursor,
                    }
                }
            }
        }
    }
}

/// `entry`, a prompt read from a file, as the composer can hold it: the same normalisation as typed text and in NFC.
fn recallable(entry: &str) -> String {
    normalise(entry).nfc().collect()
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

    /// Empties the text. A search that is open ends first ([`Composer::end_search`]).
    pub(crate) fn clear(&mut self) {
        self.end_search();
        if !self.text.is_empty() {
            self.edits
                .record(&self.text, self.cursor, InsertRecord::Discrete);
        }
        self.text.clear();
        self.cursor = 0;
        self.edited();
    }

    /// Reverts the last edit from the undo stack, pushing the current state to redo.
    fn undo(&mut self) -> Outcome {
        let outcome = self.edits.undo(&mut self.text, &mut self.cursor);
        if outcome == Outcome::Edited {
            self.edited();
        }
        outcome
    }

    /// Reapplies the last undone edit from the redo stack.
    fn redo(&mut self) -> Outcome {
        let outcome = self.edits.redo(&mut self.text, &mut self.cursor);
        if outcome == Outcome::Edited {
            self.edited();
        }
        outcome
    }

    /// The text was changed by hand, sent or cleared: it is the person's own now, and the draft a walk through the
    /// history kept does not come back.
    fn edited(&mut self) {
        self.recall = Recall::Typed;
    }

    /// Inserts text at the caret as one edit: line endings become `\n`, control characters are dropped, the text
    /// before the caret is put in NFC again so a combining mark typed after its base joins it. A search that is open ends
    /// first ([`Composer::end_search`]), so the text inserted into is the draft, never a match the search shows.
    pub(crate) fn insert(&mut self, text: &str) {
        self.insert_recorded(text, InsertRecord::Discrete);
    }

    fn insert_recorded(&mut self, text: &str, record: InsertRecord) {
        self.end_search();
        let inserted = normalise(text);
        if inserted.is_empty() {
            return;
        }
        self.edits.record(&self.text, self.cursor, record);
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
    /// text as it is, whatever a line of that text would mean). Returns the text, and whether the history gained an entry.
    pub(crate) fn used_as(&mut self, line: String) -> (String, Pushed) {
        self.end_search();
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.edits.clear();
        self.edited();
        let pushed = if self.history.back() == Some(&line) {
            Pushed::Repeat
        } else {
            self.history.push_back(line);
            if self.history.len() > HISTORY_LIMIT {
                self.history.pop_front();
            }
            Pushed::New
        };
        (text, pushed)
    }

    /// The text was refused: it stays exactly as typed, the caret at its end, and it is not in the history (it was
    /// not sent). A walk through the history is not ended: the text is still the entry it was.
    pub(crate) fn kept(&mut self) {
        self.end_search();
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
            self.edits
                .record(&self.text, self.cursor, InsertRecord::Discrete);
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
        self.edits.break_coalesce();
        true
    }

    fn history_step(&mut self, way: Way) -> bool {
        match mem::take(&mut self.recall).step(way, &mut self.text, self.cursor, &self.history) {
            Stepped::Stayed(recall) => {
                self.recall = recall;
                false
            }
            Stepped::Moved(recall) => {
                self.recall = recall;
                self.cursor = self.text.len();
                true
            }
            Stepped::Returned { cursor } => {
                self.recall = Recall::Typed;
                self.cursor = cursor;
                true
            }
        }
    }

    /// Applies a key. `width` is the composer's width in columns, for the vertical moves.
    pub(crate) fn on_key(&mut self, key: Key, width: u16) -> Outcome {
        if self.is_searching() {
            self.search_key(key);
            return Outcome::Edited;
        }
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
                let record = if c.is_whitespace() {
                    InsertRecord::Discrete
                } else {
                    InsertRecord::WordChar
                };
                self.insert_recorded(c.encode_utf8(&mut buf), record);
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
            Binding::Undo => self.undo(),
            Binding::Redo => self.redo(),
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
        self.edits.break_coalesce();
        Outcome::Edited
    }

    /// The caret's byte offset.
    pub(crate) fn caret_byte(&self) -> usize {
        self.cursor
    }

    /// Replaces the bytes `from..to` with `text` (put through the same normalisation as typed text) and puts the caret
    /// after it, as one edit. A range that is not on boundaries of the text changes nothing.
    pub(crate) fn replace(&mut self, from: usize, to: usize, text: &str) {
        self.end_search();
        if from <= to
            && self.text.is_char_boundary(from)
            && self.text.is_char_boundary(to)
            && to <= self.text.len()
        {
            self.edits
                .record(&self.text, self.cursor, InsertRecord::Discrete);
            self.text.replace_range(from..to, "");
            self.cursor = from;
            self.insert_recorded(text, InsertRecord::AlreadyRecorded);
        }
    }

    /// Whether a search through the history is open.
    pub(crate) fn is_searching(&self) -> bool {
        matches!(self.recall, Recall::Searching(_))
    }

    /// Prompts that earlier chats kept, oldest first, become the history's older end. Each goes through the same
    /// normalisation as typed text ([`recallable`]) before it can be recalled, so a file that was edited by hand cannot
    /// put an escape sequence or a control character into a prompt that Up then sends; an entry that is nothing once
    /// normalised is dropped. Entries of this chat stay newest; a prompt equal to its neighbour is kept once; past
    /// [`HISTORY_LIMIT`] the oldest go. A walk or a search that is open keeps pointing at the entries it pointed at.
    pub(crate) fn preload(&mut self, entries: Vec<String>) {
        let mut older: Vec<String> = Vec::new();
        for entry in entries {
            let entry = recallable(&entry);
            if !entry.trim().is_empty() && older.last() != Some(&entry) {
                older.push(entry);
            }
        }
        if older.last() == self.history.front() {
            older.pop();
        }
        let room = HISTORY_LIMIT.saturating_sub(self.history.len());
        let skip = older.len().saturating_sub(room);
        let older: Vec<String> = older.into_iter().skip(skip).collect();
        let added = older.len();
        for entry in older.into_iter().rev() {
            self.history.push_front(entry);
        }
        match &mut self.recall {
            Recall::Typed => {}
            Recall::Recalled { at, .. } => *at += added,
            Recall::Searching(search) => {
                if let Found::At(at) = &mut search.found {
                    *at += added;
                }
                if let Walk::Recalled { at, .. } = &mut search.before.walk {
                    *at += added;
                }
            }
        }
    }

    /// Ctrl-R: an incremental search through the history opens over the text, which stays as it is until a match replaces
    /// it on screen.
    pub(crate) fn begin_search(&mut self) -> Began {
        if self.history.is_empty() {
            return Began::NothingToSearch;
        }
        let walk = match mem::take(&mut self.recall) {
            Recall::Typed => Walk::Typed,
            Recall::Recalled { at, draft } => Walk::Recalled { at, draft },
            open @ Recall::Searching(_) => {
                self.recall = open;
                return Began::Searching;
            }
        };
        self.recall = Recall::Searching(Box::new(Search {
            query: String::new(),
            found: Found::Asking,
            before: Before {
                text: self.text.clone(),
                cursor: self.cursor,
                walk,
            },
        }));
        Began::Searching
    }

    /// The newest entry at or before `limit` (exclusive) that holds `query`, lower-cased on both sides.
    fn find(&self, query: &str, limit: usize) -> Found {
        let wanted = query.to_lowercase();
        self.history
            .iter()
            .enumerate()
            .take(limit)
            .rev()
            .find(|(_, entry)| entry.to_lowercase().contains(&wanted))
            .map_or(Found::Missing, |(at, _)| Found::At(at))
    }

    /// The composer as it was when a search began: the text and the caret.
    fn restore(&mut self, before: &Before) {
        self.text.clone_from(&before.text);
        self.cursor = before.cursor;
    }

    /// What `found` shows in the composer: the match, or what the composer held when the search began. Returns what the
    /// search stands at once it is shown: an entry that is not in the history shows as no match (it cannot be: while a
    /// search is open the history only grows at its older end, and [`Composer::preload`] moves the search's index with
    /// it), so the row never claims a match the composer is not showing.
    fn show_search(&mut self, found: Found, before: &Before) -> Found {
        match found {
            Found::At(at) => {
                if let Some(entry) = self.history.get(at) {
                    self.text.clone_from(entry);
                    self.cursor = self.text.len();
                    found
                } else {
                    self.restore(before);
                    Found::Missing
                }
            }
            Found::Asking | Found::Missing => {
                self.restore(before);
                found
            }
        }
    }

    /// Ends a search the way Esc does: the text, the caret and the walk through the history are exactly what they were when
    /// the search began. With no search open it does nothing.
    pub(crate) fn end_search(&mut self) {
        match mem::take(&mut self.recall) {
            Recall::Searching(search) => {
                let Search { before, .. } = *search;
                self.restore(&before);
                self.recall = before.walk.into();
            }
            other @ (Recall::Typed | Recall::Recalled { .. }) => self.recall = other,
        }
    }

    /// A key on the open search: Ctrl-R steps to the next older match; a character or Backspace changes the query and
    /// searches again from the newest entry; Enter takes the match into the composer (the walk through the history goes on
    /// from it) and Esc or Ctrl-C closes the search with the composer exactly as it was; every other key is not used.
    pub(crate) fn search_key(&mut self, key: Key) {
        let Recall::Searching(mut search) = mem::take(&mut self.recall) else {
            return;
        };
        match SearchKey::of(key) {
            SearchKey::Older => {
                search.found = match search.found {
                    Found::At(at) => match self.find(&search.query, at) {
                        older @ Found::At(_) => older,
                        Found::Asking | Found::Missing => Found::At(at),
                    },
                    stays @ (Found::Asking | Found::Missing) => stays,
                };
            }
            SearchKey::Type(c) if !c.is_control() => {
                search.query.push(c);
                search.found = self.find(&search.query, self.history.len());
            }
            SearchKey::Erase => {
                let kept = search
                    .query
                    .grapheme_indices(true)
                    .next_back()
                    .map_or(0, |(start, _)| start);
                search.query.truncate(kept);
                search.found = if search.query.is_empty() {
                    Found::Asking
                } else {
                    self.find(&search.query, self.history.len())
                };
            }
            SearchKey::Take => {
                let Search { found, before, .. } = *search;
                self.recall = match self.show_search(found, &before) {
                    Found::At(at) => Recall::Recalled {
                        at,
                        draft: before.into_draft(),
                    },
                    Found::Asking | Found::Missing => before.walk.into(),
                };
                return;
            }
            SearchKey::Leave => {
                self.recall = Recall::Searching(search);
                self.end_search();
                return;
            }
            SearchKey::Type(_) | SearchKey::Other => {}
        }
        search.found = self.show_search(search.found, &search.before);
        self.recall = Recall::Searching(search);
    }

    /// The open search, for the row under the composer.
    pub(crate) fn search_view(&self) -> Option<SearchView<'_>> {
        let Recall::Searching(search) = &self.recall else {
            return None;
        };
        let position = match search.found {
            Found::Asking => Position::Asking,
            Found::Missing => Position::Missing,
            Found::At(at) => {
                let wanted = search.query.to_lowercase();
                let holds = |entry: &String| entry.to_lowercase().contains(&wanted);
                let of = self.history.iter().filter(|entry| holds(entry)).count();
                let nth = 1 + self
                    .history
                    .iter()
                    .skip(at + 1)
                    .filter(|entry| holds(entry))
                    .count();
                Position::At { nth, of }
            }
        };
        Some(SearchView {
            query: &search.query,
            position,
        })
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
            self.used_as(line).0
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

    #[test]
    fn down_back_to_the_draft_puts_the_caret_where_it_was_and_not_at_the_end() {
        let mut c = sent(&["one", "two"]);
        c.insert("abc def");
        for _ in 0..4 {
            press(&mut c, KeyCode::Left);
        }
        assert_eq!(c.cursor, 3, "the caret stands after `abc`");
        press(&mut c, KeyCode::Up);
        assert_eq!(c.text, "two", "Up recalls the newest entry");
        press(&mut c, KeyCode::Down);
        assert_eq!(c.text, "abc def", "Down brings the draft back");
        assert_eq!(
            c.cursor, 3,
            "with the caret where it stood when the walk began"
        );
        // The same from a deeper walk, and with a draft that holds a new line.
        let mut c = sent(&["one", "two"]);
        c.insert("x\nyz");
        press(&mut c, KeyCode::Left);
        let at = c.cursor;
        press(&mut c, KeyCode::Up);
        press(&mut c, KeyCode::Up);
        press(&mut c, KeyCode::Down);
        press(&mut c, KeyCode::Down);
        assert_eq!((c.text.as_str(), c.cursor), ("x\nyz", at));
    }

    #[test]
    fn a_search_shown_at_an_entry_the_history_does_not_hold_is_no_match_and_the_draft_is_back() {
        let mut c = sent(&["one"]);
        c.insert("dra");
        let before = Before {
            text: "dra".to_owned(),
            cursor: 3,
            walk: Walk::Typed,
        };
        "something else".clone_into(&mut c.text);
        let shown = c.show_search(Found::At(99), &before);
        assert_eq!(
            shown,
            Found::Missing,
            "no entry 99: the row must not claim a match"
        );
        assert_eq!(
            (c.text.as_str(), c.cursor),
            ("dra", 3),
            "the composer shows the draft, not a text that is no entry"
        );
        let shown = c.show_search(Found::At(0), &before);
        assert_eq!(shown, Found::At(0), "an entry it holds is shown");
        assert_eq!(c.text, "one");
    }

    #[test]
    fn prompts_read_from_a_file_are_normalised_as_typed_text_is_and_a_blank_one_is_dropped() {
        let mut c = Composer::default();
        c.preload(vec![
            "plain".to_owned(),
            "a\u{1b}[31mred\u{0}x".to_owned(),
            "tab\there\r\nnext".to_owned(),
            "\u{1b}\u{0}".to_owned(),
            "   ".to_owned(),
            "e\u{301}".to_owned(),
        ]);
        assert_eq!(
            c.history.iter().map(String::as_str).collect::<Vec<_>>(),
            ["plain", "a[31mredx", "tab    here\nnext", "\u{e9}"],
            "a control character is not in a recalled prompt (Up then Enter would send it), a tab is four spaces, a \\r\\n is one new line, a prompt of nothing is not an entry, and a combining accent is composed"
        );
        c.on_key(Key::plain(KeyCode::Up), 40);
        assert!(
            !c.text.chars().any(|ch| ch.is_control() && ch != '\n'),
            "what Up puts in the composer holds none: {:?}",
            c.text
        );
    }

    #[test]
    fn the_earlier_phase_has_a_total_transition_table_and_the_doc_says_it() {
        use Earlier::{Awaited, Failed, NotRead, Read, Reading};
        // Rows: from; columns: reading, asked, read, failed. The same table as the type's doc.
        let table = [
            (NotRead, [Reading, NotRead, Read, Failed]),
            (Reading, [Reading, Awaited, Read, Failed]),
            (Awaited, [Awaited, Awaited, Read, Failed]),
            (Read, [Read, Read, Read, Failed]),
            (Failed, [Failed, Failed, Read, Failed]),
        ];
        for (from, to) in table {
            assert_eq!(from.reading(), to[0], "{from:?} by reading");
            assert_eq!(from.asked(), to[1], "{from:?} by asked");
            assert_eq!(from.read(), to[2], "{from:?} by read");
            assert_eq!(from.failed(), to[3], "{from:?} by failed");
        }
        assert!(Reading.is_reading() && Awaited.is_reading());
        assert!(!NotRead.is_reading() && !Read.is_reading() && !Failed.is_reading());
        assert!(Awaited.is_awaited() && !Reading.is_awaited());
    }

    /// A composer holding the draft `dra` with a search open over it that shows the match `one two`.
    fn searching_over_a_draft() -> Composer {
        let mut c = sent(&["one two"]);
        c.insert("dra");
        assert_eq!(c.begin_search(), Began::Searching);
        c.on_key(Key::char('o'), 40);
        assert!(c.is_searching(), "a search is open");
        assert_eq!(c.text, "one two", "and shows its match");
        c
    }

    #[test]
    fn every_change_that_is_not_the_searchs_ends_the_search_first_and_is_made_in_the_draft() {
        let mut c = searching_over_a_draft();
        c.clear();
        assert!(!c.is_searching() && c.text.is_empty(), "clear");

        let mut c = searching_over_a_draft();
        c.insert("!");
        assert!(!c.is_searching(), "insert");
        assert_eq!(
            c.text, "dra!",
            "insert is made in the draft, not in the match"
        );

        let mut c = searching_over_a_draft();
        let (taken, _) = c.used_as("sent".to_owned());
        assert!(!c.is_searching() && c.text.is_empty(), "used_as");
        assert_eq!(taken, "dra", "what was used is the draft, not the match");

        let mut c = searching_over_a_draft();
        c.kept();
        assert!(!c.is_searching(), "kept");
        assert_eq!(
            (c.text.as_str(), c.cursor),
            ("dra", 3),
            "the draft stays as it was"
        );

        let mut c = searching_over_a_draft();
        c.replace(0, 0, ">");
        assert!(!c.is_searching(), "replace");
        assert_eq!(c.text, ">dra", "replace is made in the draft");
    }

    #[test]
    fn word_navigation_and_undo_redo_work_with_bounded_history() {
        use crate::msg::Mods;
        let alt = |code| Key {
            code,
            mods: Mods {
                alt: true,
                ..Mods::default()
            },
        };
        let ctrl = |code| Key {
            code,
            mods: Mods {
                ctrl: true,
                ..Mods::default()
            },
        };
        let mut c = Composer::default();
        for ch in "hello world".chars() {
            c.on_key(Key::char(ch), 40);
        }
        assert_eq!(c.text(), "hello world");
        // Ctrl-Left moves to start of "world"; Alt-Left moves to start of "hello".
        c.on_key(ctrl(KeyCode::Left), 40);
        assert_eq!(c.caret_byte(), 6);
        c.on_key(alt(KeyCode::Left), 40);
        assert_eq!(c.caret_byte(), 0);
        c.on_key(ctrl(KeyCode::Right), 40);
        assert_eq!(c.caret_byte(), 5);
        // Alt-Backspace deletes "hello".
        c.on_key(alt(KeyCode::Backspace), 40);
        assert_eq!(c.text(), " world");
        // Ctrl-Z undoes the deletion; Alt-Z redoes it.
        assert_eq!(c.on_key(Key::ctrl('z'), 40), Outcome::Edited);
        assert_eq!(c.text(), "hello world");
        assert_eq!(c.on_key(alt(KeyCode::Char('z')), 40), Outcome::Edited);
        assert_eq!(c.text(), " world");
        // Undo back through coalesced word typing.
        c.on_key(Key::ctrl('z'), 40);
        assert_eq!(c.text(), "hello world");
        c.on_key(Key::ctrl('z'), 40);
        assert_eq!(c.text(), "hello ");
        c.on_key(Key::ctrl('z'), 40);
        assert_eq!(c.text(), "hello");
        c.on_key(Key::ctrl('z'), 40);
        assert_eq!(c.text(), "");
        assert_eq!(c.on_key(Key::ctrl('z'), 40), Outcome::Ignored);
        assert_eq!(key_use(Key::ctrl('z')), Some(KeyUse::Edits));
        assert_eq!(key_use(ctrl(KeyCode::Left)), Some(KeyUse::Moves));
    }
}
