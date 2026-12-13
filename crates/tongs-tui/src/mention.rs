//! The `@` file mention: a word that starts with `@` and ends at the caret offers the files of the work folder, and a
//! key writes one of them into the composer as plain text.
//!
//! Nothing is hidden. The path is written into the composer where the `@` word was (the `@` goes with the word), so the
//! prompt that is sent is exactly what the composer shows; tongs attaches no file content, and the model reads the file
//! with its read tool.
//!
//! # The word
//!
//! A mention is the word that ends at the caret ([`Word::at`]): it starts at an `@` that is the first character of the
//! text or follows white space, runs to the caret, and the caret is at the end of the word (white space or the end of
//! the text comes next). `name@host` and `(@x` are not mentions. The query is what follows the `@` up to the caret,
//! at most [`MAX_QUERY`] bytes (a longer word offers nothing).
//!
//! # The match order
//!
//! A file matches when the query's characters, lower-cased, appear in the path's lower-cased characters in order, not
//! necessarily next to each other (a subsequence). The empty query matches every file. The matches are ordered by the
//! number of characters in the path, fewest first, then by the path's bytes: a rule, so the order never depends on the
//! order the host walked or on a hash.
//!
//! # What is written
//!
//! The path as the host listed it (relative to the work folder, `/`-separated). A path with white space in it is
//! written in double quotes. A path the composer could not hold as it is (a control character, a bidirectional
//! override, a character that draws nothing ([`is_invisible_format`]), a double quote, text that is not in NFC) is left
//! out of the list and counted ([`FileList::left_out`]), never changed into another name. Only Tab writes: Enter
//! sends, whatever the row shows, so no key press both rewrites the draft and sends it.
//!
//! # When the matches are computed
//!
//! On a change, never per frame: [`Hits`] is made when the word changes ([`Mention::follow`]) and when a list arrives
//! ([`Mention::relisted`]), and the row, the pick and Tab read it. A list that arrives equal to the one shown changes
//! nothing ([`Landed::Same`]); another list keeps the pick on the path that was picked when that path is still among the
//! matches, wherever it now stands, and goes to the first match when it is not.
//!
//! # Phases
//!
//! The list's phase is [`Files`] and the mention's is [`Mention`]; both are enums whose transitions are the functions
//! on them.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::sync::Arc;

use unicode_normalization::is_nfc;

use crate::event::{Cut, FileListing};
use crate::fuzzy::{match_score, push_path_highlighted};
use crate::layout::{more_row, window_slice};
use crate::slash::rows::Form;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::width::{clean, display_width, is_invisible_format, is_terminal_hazard, suffix_within};

/// The longest query, in bytes, that still offers files.
// PIN(2026-12-11): design value. A word longer than this is not a file name typed so far; matching is linear in the
// query and the list, so the bound only keeps a pasted token from being searched for.
pub(crate) const MAX_QUERY: usize = 200;

/// The most characters of a failure's reason the row shows before it cuts the rest.
const REASON_CHARS: usize = 160;

/// The `@` word that ends at the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word {
    /// The byte offset of its `@`.
    start: usize,
    /// What follows the `@`, up to the caret.
    query: String,
}

impl Word {
    /// The mention word `text` has at `caret` (a byte offset on a character boundary), if it has one.
    pub(crate) fn at(text: &str, caret: usize) -> Option<Word> {
        let head = text.get(..caret)?;
        let tail = text.get(caret..)?;
        if tail.chars().next().is_some_and(|c| !c.is_whitespace()) {
            return None;
        }
        let start = head
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(at, c)| at + c.len_utf8());
        let query = head.get(start..)?.strip_prefix('@')?;
        (query.len() <= MAX_QUERY).then(|| Word {
            start,
            query: query.to_owned(),
        })
    }

    /// The byte offset of the word's `@`: what an insertion replaces starts here and ends at the caret.
    pub(crate) fn start(&self) -> usize {
        self.start
    }

    /// What follows the `@`.
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    /// The word as typed, `@` included.
    pub(crate) fn typed(&self) -> String {
        format!("@{}", self.query)
    }
}

/// The files the mention offers: the host's walk, with the names the composer cannot write taken out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileList {
    files: Vec<Arc<str>>,
    cut: Cut,
    left_out: usize,
}

/// Whether the composer can hold `path` as it is and a reader can tell where it ends: no control character, no
/// bidirectional override ([`is_terminal_hazard`]), no character that draws nothing ([`is_invisible_format`], so the
/// path a person reads in the row is every character of the path Tab writes, as far as that list goes), no double
/// quote, and text in NFC.
fn writable(path: &str) -> bool {
    !path.is_empty()
        && !path
            .chars()
            .any(|c| is_terminal_hazard(c) || is_invisible_format(c) || c == '"')
        && is_nfc(path)
}

/// What is written into the composer for `path`: the path, in double quotes when it holds white space.
pub(crate) fn written(path: &str) -> Cow<'_, str> {
    if path.contains(char::is_whitespace) {
        Cow::Owned(format!("\"{path}\""))
    } else {
        Cow::Borrowed(path)
    }
}

impl FileList {
    /// The list the host's walk gives, with the names the composer cannot write counted out ([`writable`]).
    pub(crate) fn vetted(listing: FileListing) -> FileList {
        let walked = listing.files.len();
        let files: Vec<Arc<str>> = listing
            .files
            .into_iter()
            .filter(|path| writable(path))
            .map(Arc::from)
            .collect();
        let left_out =
            walked - files.len() + usize::try_from(listing.left_out).unwrap_or(usize::MAX);
        FileList {
            files,
            cut: listing.cut,
            left_out,
        }
    }

    /// What the row says of the list beyond its matches: that a bound cut the walk, and how many names were left out.
    fn note(&self) -> Option<String> {
        let cut = match self.cut {
            Cut::Whole => None,
            Cut::Cut => Some("list cut".to_owned()),
        };
        let left = (self.left_out > 0).then(|| format!("{} left out", self.left_out));
        match (cut, left) {
            (None, None) => None,
            (Some(note), None) | (None, Some(note)) => Some(note),
            (Some(cut), Some(left)) => Some(format!("{cut} · {left}")),
        }
    }
}

/// The paths of a list that match a query, in the module's order: made once when the word or the list changes, and read
/// by the row, the pick and Tab. It holds the paths themselves (shared with the list, not copied), so what it names can
/// never be an index into another list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hits(Vec<Arc<str>>);

impl Hits {
    /// The paths of `list` that match `query`: ordered by fuzzy match score (highest first), then by the number of
    /// characters in the path (fewest first), then by the path's bytes, so the order depends on neither the walk nor
    /// a hash.
    fn of(list: &FileList, query: &str) -> Hits {
        let mut hits: Vec<(Reverse<i32>, usize, &Arc<str>)> = list
            .files
            .iter()
            .filter_map(|path| {
                let matched = match_score(query, path)?;
                Some((Reverse(matched.score), path.chars().count(), path))
            })
            .collect();
        crate::sort::ord(&mut hits);
        Hits(
            hits.into_iter()
                .map(|(_, _, path)| Arc::clone(path))
                .collect(),
        )
    }

    /// The matches of `query` over the list `files` offers now; none while it offers no list.
    fn over(files: &Files, query: &str) -> Hits {
        files
            .list()
            .map_or_else(Hits::default, |list| Hits::of(list, query))
    }

    /// How many paths match.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// The match at `at` (0 is the first).
    pub(crate) fn get(&self, at: usize) -> Option<&str> {
        self.0.get(at).map(|path| &**path)
    }

    /// Where `path` stands among the matches.
    fn position(&self, path: &str) -> Option<usize> {
        self.0.iter().position(|hit| &**hit == path)
    }
}

/// The list's phase: nothing is walked until the first mention opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Files {
    /// No mention has opened yet: the work folder has not been walked.
    #[default]
    NotAsked,
    /// The first walk is out; there is nothing to offer yet.
    Walking,
    /// A walk is out and an earlier list still answers meanwhile.
    Again(FileList),
    /// The last walk ended with this list.
    Listed(FileList),
    /// The last walk failed, for this reason (neutralised).
    Failed(String),
}

/// Whether the host must be asked to walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// No walk is out: ask.
    Walk,
    /// One is out: its answer will come.
    Waiting,
}

/// What a walk came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// It ended with these files.
    Listed(FileList),
    /// It failed for this reason (neutralised).
    Failed(String),
}

/// What a walk's end did to the list the mention shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landed {
    /// No walk was out: nothing changed.
    Stray,
    /// The walk ended with the list that was already shown: the matches and the pick stay as they are.
    Same,
    /// The walk ended with another list, or with none (it failed): the matches are made again over it.
    Changed,
}

impl Arrival {
    /// The phase of the list that a walk with this end leaves.
    fn into_phase(self) -> Files {
        match self {
            Arrival::Listed(list) => Files::Listed(list),
            Arrival::Failed(reason) => Files::Failed(reason),
        }
    }

    /// The failure `reason` as the row says it: neutralised and cut to [`REASON_CHARS`] characters.
    pub(crate) fn failed(reason: &str) -> Arrival {
        let clean = clean(reason);
        let flat = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        Arrival::Failed(flat.chars().take(REASON_CHARS).collect())
    }
}

impl Files {
    /// A new mention opened: the phase after it, and whether the host is asked. Every new mention refreshes the list; the
    /// last list keeps answering until the new one arrives.
    pub(crate) fn asked(self) -> (Files, Ask) {
        match self {
            Files::NotAsked | Files::Failed(_) => (Files::Walking, Ask::Walk),
            Files::Listed(list) => (Files::Again(list), Ask::Walk),
            out @ (Files::Walking | Files::Again(_)) => (out, Ask::Waiting),
        }
    }

    /// A walk ended, and whether what the mention shows can change with it. One that arrives with none out (a stray
    /// answer) changes nothing, and neither does one that ends with the list already shown.
    pub(crate) fn arrived(self, arrival: Arrival) -> (Files, Landed) {
        match self {
            Files::Walking => (arrival.into_phase(), Landed::Changed),
            Files::Again(shown) => match arrival {
                Arrival::Listed(list) if list == shown => (Files::Listed(shown), Landed::Same),
                other @ (Arrival::Listed(_) | Arrival::Failed(_)) => {
                    (other.into_phase(), Landed::Changed)
                }
            },
            stray @ (Files::NotAsked | Files::Listed(_) | Files::Failed(_)) => {
                (stray, Landed::Stray)
            }
        }
    }

    /// The list that answers now, if there is one.
    pub(crate) fn list(&self) -> Option<&FileList> {
        match self {
            Files::Again(list) | Files::Listed(list) => Some(list),
            Files::NotAsked | Files::Walking | Files::Failed(_) => None,
        }
    }
}

/// Which way Ctrl-N and Ctrl-P move the pick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Toward the match shown later in the order (Ctrl-N).
    Next,
    /// Toward the match shown earlier (Ctrl-P).
    Previous,
}

/// The mention's phase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mention {
    /// The caret is at no mention word.
    #[default]
    Shut,
    /// The word is offered; `picked` is the match Tab writes, an index into `hits` (0 is the first).
    Open {
        /// The word.
        word: Word,
        /// The picked match.
        picked: usize,
        /// The matches of the word over the list that answered when they were made ([`Mention::follow`] and
        /// [`Mention::relisted`] are the only ways to make them, so they are never for another word or another list).
        hits: Hits,
    },
    /// The person closed the row over this word (Esc): it stays closed while the word is exactly this, and any change
    /// to the word opens it again.
    Dismissed(Word),
}

/// Whether a word is a mention that was not open before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fresh {
    /// It is a new word (a `@` typed, or the caret moved to another): the list is refreshed.
    Yes,
    /// It is the same mention, typed on or the same as before.
    No,
}

impl Mention {
    /// The phase once the composer's word at the caret is `now`: and whether it is a new mention. A word that only grew or
    /// shrank at its end (same `@`) is the same mention, so it asks nothing and starts from the first match. The matches
    /// of a word that changed are made here, over the list `files` offers; a word that did not change keeps its matches
    /// and its pick.
    pub(crate) fn follow(self, now: Option<Word>, files: &Files) -> (Mention, Fresh) {
        let opened = |word: Word| {
            let hits = Hits::over(files, word.query());
            Mention::Open {
                word,
                picked: 0,
                hits,
            }
        };
        match (self, now) {
            (Mention::Shut | Mention::Open { .. } | Mention::Dismissed(_), None) => {
                (Mention::Shut, Fresh::No)
            }
            (Mention::Shut, Some(word)) => (opened(word), Fresh::Yes),
            (
                Mention::Open {
                    word: before,
                    picked,
                    hits,
                },
                Some(word),
            ) => {
                if word == before {
                    (Mention::Open { word, picked, hits }, Fresh::No)
                } else if word.start == before.start {
                    (opened(word), Fresh::No)
                } else {
                    (opened(word), Fresh::Yes)
                }
            }
            (Mention::Dismissed(before), Some(word)) => {
                if word == before {
                    (Mention::Dismissed(before), Fresh::No)
                } else if word.start == before.start {
                    (opened(word), Fresh::No)
                } else {
                    (opened(word), Fresh::Yes)
                }
            }
        }
    }

    /// Esc: the row closes over its word. A phase with no row open is as it was.
    pub(crate) fn dismissed(self) -> Mention {
        match self {
            Mention::Open { word, .. } => Mention::Dismissed(word),
            other @ (Mention::Shut | Mention::Dismissed(_)) => other,
        }
    }

    /// The pick moved one step among the matches; it stops at either end.
    pub(crate) fn stepped(self, step: Step) -> Mention {
        match self {
            Mention::Open { word, picked, hits } => {
                let picked = match step {
                    Step::Next => (picked + 1).min(hits.len().saturating_sub(1)),
                    Step::Previous => picked.saturating_sub(1),
                };
                Mention::Open { word, picked, hits }
            }
            other @ (Mention::Shut | Mention::Dismissed(_)) => other,
        }
    }

    /// Another list arrived ([`Landed::Changed`]): the matches are made again over `files`, and the pick stays on the path
    /// it was on if that path is still among them, wherever it stands now; else it goes to the first match.
    pub(crate) fn relisted(self, files: &Files) -> Mention {
        match self {
            Mention::Open { word, picked, hits } => {
                let now = Hits::over(files, word.query());
                let picked = hits
                    .get(picked)
                    .and_then(|was| now.position(was))
                    .unwrap_or(0);
                Mention::Open {
                    word,
                    picked,
                    hits: now,
                }
            }
            other @ (Mention::Shut | Mention::Dismissed(_)) => other,
        }
    }
}

/// What the row under the composer says while the mention is open.
#[derive(Debug)]
pub(crate) enum Row<'a> {
    /// The first walk is out.
    Walking,
    /// The walk failed, for this reason.
    Failed(&'a str),
    /// The list has no file for the query.
    NoMatch {
        /// The query.
        query: &'a str,
        /// The list, for what it says beside the match.
        list: &'a FileList,
    },
    /// The picked match.
    Match {
        /// The path.
        path: &'a str,
        /// Its place among the matches, from 1.
        nth: usize,
        /// How many match.
        of: usize,
        /// Whether Tab would change the composer: false when the word already is what would be written.
        inserts: bool,
        /// The list, for what it says beside the match.
        list: &'a FileList,
    },
}

impl<'a> Row<'a> {
    /// The row for `word` over `files`, with `picked` the picked one of `hits`, its matches.
    pub(crate) fn of(files: &'a Files, word: &'a Word, picked: usize, hits: &'a Hits) -> Row<'a> {
        match files {
            Files::NotAsked | Files::Walking => Row::Walking,
            Files::Failed(reason) => Row::Failed(reason),
            Files::Listed(list) | Files::Again(list) => match hits.get(picked) {
                Some(path) => Row::Match {
                    path,
                    nth: picked + 1,
                    of: hits.len(),
                    inserts: written(path) != word.typed(),
                    list,
                },
                None => Row::NoMatch {
                    query: &word.query,
                    list,
                },
            },
        }
    }
}

/// The forms of the hint row's left side for `row`, longest first, for a row `width` cells wide. The last form always
/// fits: a path that is too long loses its front, which `…` stands for, because the file's own name is its end.
pub(crate) fn forms(row: &Row<'_>, width: u16, palette: Palette) -> Vec<Form> {
    let ash = palette.style(Role::Dim);
    let bright = palette.style(Role::Text);
    let faint = palette.style(Role::Faint);
    let lead = || Line::styled("  ", Style::DEFAULT);
    let form = |line: Line, beside_status: bool| Form {
        line,
        beside_status,
    };
    match row {
        Row::Walking => vec![
            form(say("looking at the files…", ash, lead()), true),
            form(say("looking…", ash, lead()), false),
        ],
        Row::Failed(reason) => {
            let mut full = lead();
            full.push_text("files: ", ash);
            full.push_text(reason, bright);
            vec![form(full, false)]
        }
        Row::NoMatch { query, list } => {
            let shown = clean(query);
            let mut full = lead();
            full.push_text("no file matches ", ash);
            full.push_text(&format!("@{shown}"), bright);
            let mut with_note = full.clone();
            if let Some(note) = list.note() {
                with_note.push_text("  · ", faint);
                with_note.push_text(&note, ash);
            }
            vec![form(with_note, true), form(full, true)]
        }
        Row::Match {
            path,
            nth,
            of,
            inserts,
            list,
        } => {
            let count = format!("{nth}/{of}");
            let path_form = |text: &str| {
                let mut line = lead();
                line.push_text(text, bright);
                line
            };
            let shown = clean(path);
            let tab = |mut line: Line| {
                if *inserts {
                    line.push_text("  ", Style::DEFAULT);
                    line.push_text("tab", bright);
                    line.push_text(" insert", ash);
                }
                line
            };
            let counted = |mut line: Line| {
                line.push_text("  ", Style::DEFAULT);
                line.push_text(&count, ash);
                line
            };
            let mut out = Vec::new();
            if let Some(note) = list.note() {
                let mut line = counted(tab(path_form(&shown)));
                line.push_text("  · ", faint);
                line.push_text(&note, ash);
                out.push(form(line, true));
            }
            out.push(form(counted(tab(path_form(&shown))), true));
            out.push(form(tab(path_form(&shown)), true));
            // The last resort: the path alone, its front cut so that its end, the file's name, stays.
            let room = width.saturating_sub(2);
            let alone = if display_width(&shown) <= room {
                shown
            } else {
                let kept = suffix_within(&shown, room.saturating_sub(1));
                format!("…{kept}")
            };
            out.push(form(path_form(&alone), false));
            out
        }
    }
}

/// Renders up to `budget` inline popup rows for an open `@` mention, windowed around `picked` so only visible paths
/// are styled each frame.
pub(crate) fn popup_rows(
    files: &Files,
    word: &Word,
    picked: usize,
    hits: &Hits,
    budget: usize,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    if files.list().is_none() || hits.len() == 0 || budget == 0 {
        return Vec::new();
    }
    let slice = window_slice(hits.len(), picked, budget);
    let mut rows = Vec::with_capacity(budget);
    if slice.above > 0 {
        rows.push(more_row(slice.above, palette));
    }
    let room = width.saturating_sub(4);
    for idx in slice.start..slice.end {
        let Some(raw) = hits.get(idx) else {
            continue;
        };
        let selected = idx == picked;
        let shown = clean(raw);
        let (dir_style, file_style, hit_style, prefix_style) = if selected {
            (
                palette.on(Role::Dim, Tint::Selected),
                palette.on(Role::Text, Tint::Selected),
                palette.on(Role::Accent, Tint::Selected).bold(),
                palette.on(Role::Accent, Tint::Selected).bold(),
            )
        } else {
            (
                palette.style(Role::Dim),
                palette.style(Role::Text),
                palette.style(Role::Accent).bold(),
                Style::DEFAULT,
            )
        };
        let mut line = Line::styled(if selected { "  ▸ " } else { "    " }, prefix_style);
        let positions = match_score(word.query(), &shown).map_or_else(Vec::new, |m| m.positions);
        if display_width(&shown) <= room {
            push_path_highlighted(
                &mut line, &shown, &positions, dir_style, file_style, hit_style,
            );
        } else {
            let kept = suffix_within(&shown, room.saturating_sub(1));
            let dropped = shown.chars().count().saturating_sub(kept.chars().count());
            let shifted: Vec<usize> = positions
                .into_iter()
                .filter_map(|pos| pos.checked_sub(dropped))
                .collect();
            line.push_text("…", dir_style);
            push_path_highlighted(&mut line, kept, &shifted, dir_style, file_style, hit_style);
        }
        let mut line = line.truncated(width);
        if selected {
            line.pad_surface(width, Tint::Selected, palette);
        }
        rows.push(line);
    }
    if slice.below > 0 {
        rows.push(more_row(slice.below, palette));
    }
    rows
}

/// `line` with `text` added in `style`.
fn say(text: &str, style: Style, mut line: Line) -> Line {
    line.push_text(text, style);
    line
}

#[cfg(test)]
mod tests;
