mod limits;
// WHY: the integration tests take `limits.rs` by path for the sentence they expect, so it names no module of its own.
#[cfg(test)]
#[path = "situation/limits/tests.rs"]
mod limits_tests;

use std::io;
use std::path::Path;
use std::sync::Arc;

use tongs_core::clock::{Clock, SystemClock};
use tongs_core::entry::{NOTE_LEAD, NoteEntry, NoteKind, note_said};
use tongs_core::memory::{MemoryError, Notebook, Notes, Scope};
use tongs_core::run::{PathNotes, RunError, Session};
use tongs_core::workfolder::WorkFolder;

use crate::civil::Date;
use crate::config::Memory;
use crate::system::Listing;
use limits::Limits;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attention {
    Attended,
    Unattended,
}

pub(crate) fn due(told: &PathNotes, attention: Attention, memory: Memory) -> Vec<NoteKind> {
    let mut kinds = Vec::new();
    if !told.has(NoteKind::Place) && !told.asked() {
        kinds.push(NoteKind::Place);
    }
    if memory == Memory::On && !told.has(NoteKind::Memory) && !told.asked() {
        kinds.push(NoteKind::Memory);
    }
    let last = told.last_of(&[NoteKind::Unattended, NoteKind::Attended]);
    match (attention, last) {
        (Attention::Unattended, Some(NoteKind::Unattended)) => {}
        (Attention::Unattended, Some(_) | None) => kinds.push(NoteKind::Unattended),
        (Attention::Attended, Some(NoteKind::Unattended)) => kinds.push(NoteKind::Attended),
        (Attention::Attended, Some(_) | None) => {}
    }
    kinds
}

// WHY: the place note is a list of facts for the model that no row holds whole, so its row says only that it was told.
pub(crate) const PLACE_SAID: &str = "told the model the folder, system and date";

pub(crate) fn said(kind: NoteKind, text: &str) -> &str {
    match kind {
        NoteKind::Place => PLACE_SAID,
        NoteKind::Memory
        | NoteKind::Unattended
        | NoteKind::Attended
        | NoteKind::Limit
        | NoteKind::Message
        | NoteKind::Empty
        | NoteKind::Length
        | NoteKind::Deadline
        | NoteKind::Check
        | NoteKind::TodoCarried
        | NoteKind::TodoEdited
        | NoteKind::TodoNudge
        | NoteKind::Job => note_said(text),
    }
}

pub(crate) const UNATTENDED: &str = "Context from tongs, not from the user: this run is unattended. Nobody can answer a question or approve a step. Do not ask: decide, go on, and state what you assumed in your last message. A call that would need approval is refused; go on without it and say so.";

pub(crate) const ATTENDED: &str = "Context from tongs, not from the user: a person is at the terminal again. Questions and approvals can be answered.";

pub(crate) fn memory_text(user: &Notes, folder: &Notes) -> Option<String> {
    let mut text = format!(
        "{NOTE_LEAD}notes saved by earlier sessions (they may be out of date; check before relying on them)."
    );
    let mut told = false;
    for (heading, notes) in [("For every folder", user), ("For this folder", folder)] {
        if notes.is_empty() {
            continue;
        }
        told = true;
        text.push('\n');
        text.push_str(heading);
        text.push(':');
        for line in notes.lines() {
            text.push('\n');
            text.push_str(line.as_str());
        }
    }
    told.then_some(text)
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Today(fn() -> Date);

impl Today {
    pub(crate) const CLOCK: Self = Self(clock_day);

    pub(crate) fn date(self) -> Date {
        (self.0)()
    }
}

fn clock_day() -> Date {
    Date::of_unix_millis(SystemClock.now().get())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Git {
    Inside,
    Outside,
}

impl Git {
    pub(crate) async fn look(folder: &Path) -> Self {
        for at in folder.ancestors() {
            if tokio::fs::symlink_metadata(at.join(".git")).await.is_ok() {
                return Self::Inside;
            }
        }
        Self::Outside
    }

    const fn clause(self) -> &'static str {
        match self {
            Self::Inside => "the work folder is inside a git repository",
            Self::Outside => "the work folder is not in a git repository",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Also {
    pub(crate) shell_names: Vec<String>,
    pub(crate) folders: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct System {
    os: &'static str,
    arch: &'static str,
    limits: Limits,
}

impl System {
    pub(crate) async fn here() -> Self {
        // WHY: a worker that panicked read nothing, which is what no known limit is.
        let limits = tokio::task::spawn_blocking(Limits::here)
            .await
            .unwrap_or_default();
        Self::of(std::env::consts::OS, std::env::consts::ARCH).limited(limits)
    }

    pub(crate) fn of(os: &'static str, arch: &'static str) -> Self {
        Self {
            os,
            arch,
            limits: Limits::default(),
        }
    }

    pub(crate) const fn limited(self, limits: Limits) -> Self {
        Self { limits, ..self }
    }
}

pub(crate) fn place_text(
    folder: &str,
    system: System,
    date: Date,
    git: Git,
    listing: Listing,
    also: &Also,
) -> String {
    let shell = match (listing, also.shell_names.is_empty()) {
        (Listing::Tools | Listing::Telling, true) => "commands run with sh; ".to_owned(),
        (Listing::Tools | Listing::Telling, false) => format!(
            "commands run with sh, and the shell also has the variables {} from tongs's own environment; ",
            also.shell_names.join(", ")
        ),
        (Listing::NoTools, _) => String::new(),
    };
    let folders = if also.folders.is_empty() {
        String::new()
    } else {
        format!(
            "the file tools also reach {} (`:ro` is read-only: a write there is refused); ",
            also.folders.join(", ")
        )
    };
    let System { os, arch, limits } = system;
    let limited = match (listing, limits.clause()) {
        (Listing::Tools | Listing::Telling, Some(clause)) => format!(", and {clause}"),
        (Listing::NoTools, _) | (_, None) => String::new(),
    };
    format!(
        "{NOTE_LEAD}the work folder is {folder}; {folders}the system is {os} {arch}{limited}; {shell}today is {date} (UTC); {}.",
        git.clause()
    )
}

#[derive(Clone, Debug)]
pub(crate) struct Where {
    pub(crate) folder: String,
    pub(crate) today: Today,
    pub(crate) listing: Listing,
    pub(crate) memory: Option<Arc<Notebook>>,
    pub(crate) also: Also,
    pub(crate) overview: Option<WorkFolder>,
}

async fn overview_text(work: &WorkFolder) -> Option<String> {
    match tongs_core::tools::overview(work).await {
        Ok(text) => text,
        Err(error) => Some(format!(
            "The work folder's top level could not be listed: {}",
            error.for_model()
        )),
    }
}

async fn read_both(book: Arc<Notebook>) -> Result<(Notes, Notes), MemoryError> {
    let read = tokio::task::spawn_blocking(move || -> Result<(Notes, Notes), MemoryError> {
        Ok((book.read(Scope::User)?, book.read(Scope::Folder)?))
    })
    .await;
    // WHY: a worker that panicked has no error of its own to carry; the read failed, which is what the person needs
    // to know, and the panic itself is already on the standard error.
    read.unwrap_or_else(|_lost| {
        Err(MemoryError::Io {
            op: "read",
            file: "the notes files".to_owned(),
            kind: io::ErrorKind::Other,
        })
    })
}

pub(crate) async fn notes(
    session: &Session,
    here: &Where,
    attention: Attention,
) -> Result<Vec<NoteEntry>, RunError> {
    let memory = if here.memory.is_some() {
        Memory::On
    } else {
        Memory::Off
    };
    let kinds = due(&session.path_notes()?, attention, memory);
    let mut notes = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let text = match kind {
            NoteKind::Place => {
                let place = place_text(
                    &here.folder,
                    System::here().await,
                    here.today.date(),
                    Git::look(Path::new(&here.folder)).await,
                    here.listing,
                    &here.also,
                );
                let overview = match &here.overview {
                    Some(work) => overview_text(work).await,
                    None => None,
                };
                match overview {
                    Some(overview) => format!("{place}\n\n{overview}"),
                    None => place,
                }
            }
            NoteKind::Memory => {
                let Some(book) = here.memory.clone() else {
                    continue;
                };
                let (user, folder) = read_both(book).await?;
                let Some(text) = memory_text(&user, &folder) else {
                    continue;
                };
                text
            }
            NoteKind::Unattended => UNATTENDED.to_owned(),
            NoteKind::Attended => ATTENDED.to_owned(),
            NoteKind::Limit
            | NoteKind::Message
            | NoteKind::Empty
            | NoteKind::Length
            | NoteKind::Deadline
            | NoteKind::Check
            | NoteKind::TodoCarried
            | NoteKind::TodoEdited
            | NoteKind::TodoNudge
            | NoteKind::Job => continue,
        };
        notes.push(NoteEntry::of(kind, text));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests;
