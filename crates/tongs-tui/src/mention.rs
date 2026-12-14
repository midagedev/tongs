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

// PIN(2026-12-11): design value. A word longer than this is not a file name typed so far; matching is linear in the
// query and the list, so the bound only keeps a pasted token from being searched for.
pub(crate) const MAX_QUERY: usize = 200;

const REASON_CHARS: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word {
    start: usize,
    query: String,
}

impl Word {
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

    pub(crate) fn start(&self) -> usize {
        self.start
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn typed(&self) -> String {
        format!("@{}", self.query)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileList {
    files: Vec<Arc<str>>,
    cut: Cut,
    left_out: usize,
}

fn writable(path: &str) -> bool {
    !path.is_empty()
        && !path
            .chars()
            .any(|c| is_terminal_hazard(c) || is_invisible_format(c) || c == '"')
        && is_nfc(path)
}

pub(crate) fn written(path: &str) -> Cow<'_, str> {
    if path.contains(char::is_whitespace) {
        Cow::Owned(format!("\"{path}\""))
    } else {
        Cow::Borrowed(path)
    }
}

impl FileList {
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hits(Vec<Arc<str>>);

impl Hits {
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

    fn over(files: &Files, query: &str) -> Hits {
        files
            .list()
            .map_or_else(Hits::default, |list| Hits::of(list, query))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn get(&self, at: usize) -> Option<&str> {
        self.0.get(at).map(|path| &**path)
    }

    fn position(&self, path: &str) -> Option<usize> {
        self.0.iter().position(|hit| &**hit == path)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Files {
    #[default]
    NotAsked,
    Walking,
    Again(FileList),
    Listed(FileList),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Walk,
    Waiting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Arrival {
    Listed(FileList),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landed {
    Stray,
    Same,
    Changed,
}

impl Arrival {
    fn into_phase(self) -> Files {
        match self {
            Arrival::Listed(list) => Files::Listed(list),
            Arrival::Failed(reason) => Files::Failed(reason),
        }
    }

    pub(crate) fn failed(reason: &str) -> Arrival {
        let clean = clean(reason);
        let flat = clean.split_whitespace().collect::<Vec<_>>().join(" ");
        Arrival::Failed(flat.chars().take(REASON_CHARS).collect())
    }
}

impl Files {
    pub(crate) fn asked(self) -> (Files, Ask) {
        match self {
            Files::NotAsked | Files::Failed(_) => (Files::Walking, Ask::Walk),
            Files::Listed(list) => (Files::Again(list), Ask::Walk),
            out @ (Files::Walking | Files::Again(_)) => (out, Ask::Waiting),
        }
    }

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

    pub(crate) fn list(&self) -> Option<&FileList> {
        match self {
            Files::Again(list) | Files::Listed(list) => Some(list),
            Files::NotAsked | Files::Walking | Files::Failed(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Next,
    Previous,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mention {
    #[default]
    Shut,
    Open {
        word: Word,
        picked: usize,
        hits: Hits,
    },
    Dismissed(Word),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fresh {
    Yes,
    No,
}

impl Mention {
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

    pub(crate) fn dismissed(self) -> Mention {
        match self {
            Mention::Open { word, .. } => Mention::Dismissed(word),
            other @ (Mention::Shut | Mention::Dismissed(_)) => other,
        }
    }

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

#[derive(Debug)]
pub(crate) enum Row<'a> {
    Walking,
    Failed(&'a str),
    NoMatch {
        query: &'a str,
        list: &'a FileList,
    },
    Match {
        path: &'a str,
        nth: usize,
        of: usize,
        inserts: bool,
        list: &'a FileList,
    },
}

impl<'a> Row<'a> {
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

fn say(text: &str, style: Style, mut line: Line) -> Line {
    line.push_text(text, style);
    line
}

#[cfg(test)]
mod tests;
