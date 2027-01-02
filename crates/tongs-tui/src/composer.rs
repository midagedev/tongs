use crate::msg::{Key, KeyCode};
use crate::width::grapheme_width;
use std::collections::VecDeque;
use std::mem;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

pub(crate) const PROMPT_WIDTH: u16 = 2;
// PIN(2026-12-11): design value; a thousand prompts of a project reach back weeks of use, and a search over them is
// a scan of a few hundred kilobytes of text. The host reads at most this many from its file.
pub const HISTORY_LIMIT: usize = 1000;

const UNDO_LIMIT: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Edited,
    SubmitRequested,
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyUse {
    Edits,
    Moves,
    Recalls,
    Sends,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binding {
    Insert(char),
    NewLine,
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

#[must_use]
pub fn key_use(key: Key) -> Option<KeyUse> {
    Binding::of(key).map(Binding::uses)
}

#[must_use]
pub fn is_interrupt_key(key: Key) -> bool {
    key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.mods.ctrl)
}

#[must_use]
pub fn opens_editor(key: Key) -> bool {
    key.code == KeyCode::Char('g') && key.mods.ctrl && !key.mods.alt
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisualRow {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) ends_line: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Composer {
    text: String,
    cursor: usize,
    history: VecDeque<String>,
    // WHY: undo can bring a prompt back as it was sent, and then it is not the person's draft; over one that Up shows, this is of the draft.
    is_old: bool,
    recall: Recall,
    covered: String,
    is_due: bool,
    given: String,
    edits: EditHistory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Coalesce {
    #[default]
    Idle,
    Word,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InsertRecord {
    AlreadyRecorded,
    Discrete,
    WordChar,
}

#[derive(Clone, Debug, Default)]
struct Step {
    text: String,
    cursor: usize,
    covered: String,
    is_old: bool,
}

#[derive(Debug, Default)]
struct EditHistory {
    undo: Vec<Step>,
    redo: Vec<Step>,
    coalesce: Coalesce,
}

fn push_step(steps: &mut Vec<Step>, step: Step) {
    if steps.len() >= UNDO_LIMIT {
        steps.remove(0);
    }
    steps.push(step);
}

impl EditHistory {
    fn record(&mut self, step: impl FnOnce() -> Step, kind: InsertRecord) {
        let coalesce_next = match kind {
            InsertRecord::AlreadyRecorded => return,
            InsertRecord::Discrete => Coalesce::Idle,
            InsertRecord::WordChar => Coalesce::Word,
        };
        self.redo.clear();
        if coalesce_next == Coalesce::Word && self.coalesce == Coalesce::Word {
            return;
        }
        push_step(&mut self.undo, step());
        self.coalesce = coalesce_next;
    }

    fn lay_under(&mut self, step: Step) {
        push_step(&mut self.undo, step);
        self.coalesce = Coalesce::Idle;
    }

    fn undo(&mut self, now: Step) -> Option<Step> {
        let step = self.undo.pop()?;
        push_step(&mut self.redo, now);
        self.coalesce = Coalesce::Idle;
        Some(step)
    }

    fn redo(&mut self, now: Step) -> Option<Step> {
        let step = self.redo.pop()?;
        push_step(&mut self.undo, now);
        self.coalesce = Coalesce::Idle;
        Some(step)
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

#[derive(Debug, Default)]
enum Recall {
    #[default]
    Typed,
    Recalled {
        at: usize,
        draft: Draft,
    },
    Searching(Box<Search>),
}

#[derive(Debug)]
struct Draft {
    text: String,
    cursor: usize,
}

#[derive(Debug)]
enum Walk {
    Typed,
    Recalled { at: usize, draft: Draft },
}

impl From<Walk> for Recall {
    fn from(walk: Walk) -> Recall {
        match walk {
            Walk::Typed => Recall::Typed,
            Walk::Recalled { at, draft } => Recall::Recalled { at, draft },
        }
    }
}

#[derive(Debug)]
struct Before {
    text: String,
    cursor: usize,
    walk: Walk,
}

impl Before {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Found {
    Asking,
    Missing,
    At(usize),
}

#[derive(Debug)]
struct Search {
    query: String,
    found: Found,
    before: Before,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Position {
    Asking,
    Missing,
    At { nth: usize, of: usize },
}

#[derive(Debug)]
pub(crate) struct SearchView<'a> {
    pub(crate) query: &'a str,
    pub(crate) position: Position,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Earlier {
    #[default]
    NotRead,
    Reading,
    Awaited,
    Read,
    Failed,
}

impl Earlier {
    pub(crate) fn reading(self) -> Earlier {
        match self {
            Earlier::NotRead => Earlier::Reading,
            kept @ (Earlier::Reading | Earlier::Awaited | Earlier::Read | Earlier::Failed) => kept,
        }
    }

    pub(crate) fn asked(self) -> Earlier {
        match self {
            Earlier::Reading | Earlier::Awaited => Earlier::Awaited,
            kept @ (Earlier::NotRead | Earlier::Read | Earlier::Failed) => kept,
        }
    }

    pub(crate) fn read(self) -> Earlier {
        match self {
            Earlier::NotRead
            | Earlier::Reading
            | Earlier::Awaited
            | Earlier::Read
            | Earlier::Failed => Earlier::Read,
        }
    }

    pub(crate) fn failed(self) -> Earlier {
        match self {
            Earlier::NotRead
            | Earlier::Reading
            | Earlier::Awaited
            | Earlier::Read
            | Earlier::Failed => Earlier::Failed,
        }
    }

    pub(crate) fn is_reading(self) -> bool {
        match self {
            Earlier::Reading | Earlier::Awaited => true,
            Earlier::NotRead | Earlier::Read | Earlier::Failed => false,
        }
    }

    pub(crate) fn is_awaited(self) -> bool {
        self == Earlier::Awaited
    }
}

enum SearchKey {
    Older,
    Type(char),
    Erase,
    Take,
    Leave,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Began {
    Searching,
    NothingToSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pushed {
    New,
    Repeat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Older,
    Newer,
}

#[derive(Debug)]
enum Stepped {
    Stayed(Recall),
    Moved(Recall),
    Returned { cursor: usize },
}

impl Recall {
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

fn joined(first: &str, second: &str) -> String {
    match (first.trim().is_empty(), second.is_empty()) {
        (true, _) => second.to_owned(),
        (false, true) => first.to_owned(),
        (false, false) => format!("{first}\n{second}"),
    }
}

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

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn clear(&mut self) {
        self.uncover_draft();
        self.write_over("");
        self.given.clear();
    }

    pub(crate) fn write_over(&mut self, text: &str) {
        self.end_search();
        if self.text.is_empty() {
            self.cover();
            self.insert(text);
        } else {
            self.replace(0, self.text.len(), text);
        }
    }

    pub(crate) fn insert_given(&mut self, text: &str) {
        self.insert(text);
        self.given.clone_from(&self.text);
    }

    pub(crate) fn own_given(&mut self) {
        self.given.clear();
    }

    pub(crate) fn let_go(&mut self) {
        self.write_over("");
        self.show_covered();
    }

    fn step(&self) -> Step {
        Step {
            text: self.text.clone(),
            cursor: self.cursor,
            covered: self.covered.clone(),
            is_old: self.is_old,
        }
    }

    fn go_to(&mut self, step: Option<Step>) -> Outcome {
        let Some(step) = step else {
            return Outcome::Ignored;
        };
        self.cursor = step.cursor.min(step.text.len());
        self.text = step.text;
        self.covered = step.covered;
        self.is_old = step.is_old;
        Outcome::Edited
    }

    fn undo(&mut self) -> Outcome {
        self.cover();
        let step = self.edits.undo(self.step());
        self.go_to(step)
    }

    fn redo(&mut self) -> Outcome {
        if self.is_recalled() {
            return Outcome::Ignored;
        }
        let step = self.edits.redo(self.step());
        self.go_to(step)
    }

    fn record(&mut self, kind: InsertRecord) {
        self.cover();
        let is_old = mem::take(&mut self.is_old);
        let step = || Step {
            text: self.text.clone(),
            cursor: self.cursor,
            covered: self.covered.clone(),
            is_old,
        };
        self.edits.record(step, kind);
    }

    // WHY: a prompt brought back by Up is the person's once it is changed, and the draft it stands over is nowhere else.
    fn cover(&mut self) {
        let draft = match mem::take(&mut self.recall) {
            Recall::Recalled { draft, .. } => draft,
            stays @ (Recall::Typed | Recall::Searching(_)) => {
                self.recall = stays;
                return;
            }
        };
        let is_old = mem::replace(&mut self.is_old, true);
        self.edits.lay_under(Step {
            text: draft.text.clone(),
            cursor: draft.cursor,
            covered: self.covered.clone(),
            is_old,
        });
        if !is_old && !draft.text.trim().is_empty() && draft.text != self.given {
            self.covered = joined(&draft.text, &self.covered);
        }
    }

    pub(crate) fn show_due(&mut self) {
        if mem::take(&mut self.is_due) {
            self.show_covered();
        }
    }

    fn show_covered(&mut self) -> bool {
        if self.covered.is_empty() || !self.text.is_empty() {
            return false;
        }
        self.is_old = false;
        self.text = mem::take(&mut self.covered);
        self.cursor = self.text.len();
        self.edits.break_coalesce();
        true
    }

    pub(crate) fn insert(&mut self, text: &str) {
        self.insert_recorded(text, InsertRecord::Discrete);
    }

    fn insert_recorded(&mut self, text: &str, record: InsertRecord) {
        self.end_search();
        let inserted = normalise(text);
        if inserted.is_empty() {
            return;
        }
        self.record(record);
        let after = self.text.split_off(self.cursor);
        self.text.push_str(&inserted);
        let composed: String = self.text.nfc().collect();
        self.cursor = composed.len();
        self.text = composed;
        self.text.push_str(&after);
    }

    pub(crate) fn submission(&self) -> Option<&str> {
        (!self.text.trim().is_empty()).then_some(self.text.as_str())
    }

    pub(crate) fn used_as(&mut self, line: String) -> (String, Pushed) {
        self.end_search();
        self.cover();
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.is_old = false;
        self.given.clear();
        self.edits.clear();
        self.is_due = true;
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

    // WHY: a prompt brought back by Up is in the history still; the draft it stands over is nowhere else.
    pub(crate) fn uncover_draft(&mut self) {
        self.end_search();
        match mem::take(&mut self.recall) {
            Recall::Recalled { draft, .. } if !draft.text.trim().is_empty() => {
                self.text = draft.text;
                self.cursor = draft.cursor;
            }
            Recall::Recalled { .. } if !self.covered.is_empty() => {
                self.text.clear();
            }
            stays @ (Recall::Typed | Recall::Recalled { .. } | Recall::Searching(_)) => {
                self.recall = stays;
            }
        }
        if !self.covered.is_empty() {
            if mem::take(&mut self.is_old) {
                self.text.clear();
            }
            self.text = joined(&self.text, &mem::take(&mut self.covered));
            self.cursor = self.text.len();
        }
    }

    pub(crate) fn set_aside(&mut self) -> String {
        self.uncover_draft();
        let draft = self.submission().unwrap_or_default().to_owned();
        self.clear();
        if !draft.is_empty() {
            self.edits.clear();
        }
        draft
    }

    pub(crate) fn holds_as_inserted(&self, text: &str) -> bool {
        normalise(text).nfc().eq(self.text.chars())
    }

    pub(crate) fn has_own_text(&self) -> bool {
        matches!(self.recall, Recall::Typed) && self.submission().is_some()
    }

    pub(crate) fn is_recalled(&self) -> bool {
        matches!(self.recall, Recall::Recalled { .. })
    }

    pub(crate) fn holds_a_sent_prompt(&self) -> bool {
        self.is_recalled() || self.is_old
    }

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
            self.record(InsertRecord::Discrete);
            self.text.replace_range(from..to, "");
            self.cursor = from;
        }
    }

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
                if self.move_vertical(width, true)
                    || self.history_step(Way::Newer)
                    || self.show_covered()
                {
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

    pub(crate) fn caret_byte(&self) -> usize {
        self.cursor
    }

    pub(crate) fn replace(&mut self, from: usize, to: usize, text: &str) {
        self.end_search();
        if from <= to
            && self.text.is_char_boundary(from)
            && self.text.is_char_boundary(to)
            && to <= self.text.len()
        {
            self.record(InsertRecord::Discrete);
            self.text.replace_range(from..to, "");
            self.cursor = from;
            self.insert_recorded(text, InsertRecord::AlreadyRecorded);
        }
    }

    pub(crate) fn is_searching(&self) -> bool {
        matches!(self.recall, Recall::Searching(_))
    }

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

    fn restore(&mut self, before: &Before) {
        self.text.clone_from(&before.text);
        self.cursor = before.cursor;
    }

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
                search.query = search.query.nfc().collect();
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

    pub(crate) fn row_text(&self, row: &VisualRow) -> &str {
        self.text.get(row.start..row.end).unwrap_or("")
    }
}

#[cfg(test)]
mod tests {
    impl Composer {
        fn used(&mut self) -> String {
            let line = self.text.clone();
            let text = self.used_as(line).0;
            self.show_covered();
            text
        }

        pub(crate) fn covered_texts(&self) -> Vec<String> {
            let draft = |draft: &Draft| draft.text.clone();
            let mut texts = vec![self.text.clone(), self.covered.clone()];
            match &self.recall {
                Recall::Typed => {}
                Recall::Recalled { draft: under, .. } => texts.push(draft(under)),
                Recall::Searching(search) => {
                    texts.push(search.before.text.clone());
                    if let Walk::Recalled { draft: under, .. } = &search.before.walk {
                        texts.push(draft(under));
                    }
                }
            }
            texts
        }

        pub(crate) fn sent_texts(&self) -> Vec<String> {
            self.history.iter().cloned().collect()
        }

        pub(crate) fn undone_texts(&self) -> Vec<String> {
            let steps = self.edits.undo.iter().chain(&self.edits.redo);
            steps
                .flat_map(|step| [step.text.clone(), step.covered.clone()])
                .collect()
        }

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
    fn a_draft_under_a_recalled_prompt_comes_back_once_that_prompt_is_sent_or_cleared() {
        for changes in [false, true] {
            for clears in [false, true] {
                let mut c = Composer::default();
                typed(&mut c, "sent");
                c.take_submit();
                typed(&mut c, "draft");
                press(&mut c, KeyCode::Up);
                if changes {
                    typed(&mut c, "!");
                }
                if clears {
                    c.let_go();
                } else {
                    assert_eq!(
                        c.take_submit().as_deref(),
                        Some(if changes { "sent!" } else { "sent" })
                    );
                }
                assert_eq!(c.text, "draft", "changes {changes}, clears {clears}");
            }
        }
    }

    #[test]
    fn undo_and_redo_carry_the_draft_that_waits_under_the_text() {
        let mut c = Composer::default();
        typed(&mut c, "sent");
        c.take_submit();
        typed(&mut c, "draft");
        press(&mut c, KeyCode::Up);
        c.let_go();
        c.undo();
        assert_eq!((c.text.as_str(), c.covered.as_str()), ("sent", "draft"));
        c.redo();
        assert_eq!((c.text.as_str(), c.covered.as_str()), ("draft", ""));
        press(&mut c, KeyCode::Up);
        assert_eq!(
            c.redo(),
            Outcome::Ignored,
            "nothing to do again over a recalled prompt"
        );
        c.undo();
        assert_eq!((c.text.as_str(), c.covered.as_str()), ("draft", ""));
    }

    #[test]
    fn a_search_typed_in_jamo_finds_the_syllables_of_the_history() {
        let mut c = Composer::default();
        typed(&mut c, "한글 메시지");
        c.take_submit();
        c.begin_search();
        for jamo in ['\u{1112}', '\u{1161}', '\u{11ab}'] {
            c.search_key(Key::char(jamo));
        }
        assert_eq!(c.text, "한글 메시지");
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
        assert_eq!(c.on_key(shifted, 40), Outcome::Edited, "shift+enter edits");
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
            "so does ctrl+j"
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
        c.on_key(ctrl(KeyCode::Left), 40);
        assert_eq!(c.caret_byte(), 6);
        c.on_key(alt(KeyCode::Left), 40);
        assert_eq!(c.caret_byte(), 0);
        c.on_key(ctrl(KeyCode::Right), 40);
        assert_eq!(c.caret_byte(), 5);
        c.on_key(alt(KeyCode::Backspace), 40);
        assert_eq!(c.text(), " world");
        assert_eq!(c.on_key(Key::ctrl('z'), 40), Outcome::Edited);
        assert_eq!(c.text(), "hello world");
        assert_eq!(c.on_key(alt(KeyCode::Char('z')), 40), Outcome::Edited);
        assert_eq!(c.text(), " world");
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
