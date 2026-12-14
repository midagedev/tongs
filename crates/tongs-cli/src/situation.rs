//! The notes a run writes before its message (design §7.6): what is true only now, said to the model once as a note of
//! the journal, never in the system text ([`crate::system`]). The bytes sent are the bytes stored, so the prefix never
//! moves.
//!
//! - **place**: once per session, before the first message of the first run: the work folder, the platform, the date and
//!   whether the folder is in a git repository.
//! - **memory**: once per session, after the place note and before the first message, when memory is on and a notes file
//!   holds a line: the lines of the person's file and of this folder's, as earlier sessions and the person left them
//!   ([`memory_text`]). It is read when the session's first message is sent and never again, so what a session saves is
//!   seen from the next session on and the prefix never moves.
//! - **unattended**: at the start of a `tongs run` whose path's last attended or unattended note is not `unattended`.
//! - **attended**: at the start of a chat's run whose path's last such note is `unattended`. A chat on a path with no such
//!   note writes nothing: attended is the unstated default.
//!
//! Whether a note is due is a function of the notes the model is told ([`PathNotes`], read off the session's path) and
//! the run's inputs ([`Attention`]), computed in one place, [`due`]; nothing is kept in memory between runs. The notes of
//! a compaction's covered turns are in the summary, not on the told path, so a note a summary stands for is due again
//! where it is needed, except the place note, which is written with the first message and never after one.
//!
//! The date is the UTC civil date of the clock when the place note is written, which is when the session's first run
//! begins; it is never refreshed. It is UTC because there is no timezone source without a dependency, and the note says
//! so, which keeps it true.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tongs_core::entry::{NOTE_LEAD, NoteEntry, NoteKind};
use tongs_core::memory::{MemoryError, Notebook, Notes, Scope};
use tongs_core::run::{PathNotes, RunError, Session};
use tongs_core::workfolder::WorkFolder;

use crate::civil::Date;
use crate::config::Memory;
use crate::system::Listing;

/// Who the run has, as the host knows it: the run's input a note depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attention {
    /// A person is at the terminal: the chat.
    Attended,
    /// Nobody can answer or approve: `tongs run`.
    Unattended,
}

/// The note kinds due before the message of a run with `attention`, in the order they are written: the place note, the
/// memory note when memory is `on`, then the note of who is there. The one place the rule is written.
pub(crate) fn due(told: &PathNotes, attention: Attention, memory: Memory) -> Vec<NoteKind> {
    let mut kinds = Vec::new();
    // Once per session, with the first message: a path that holds a message already has had its first run.
    if !told.has(NoteKind::Place) && !told.asked() {
        kinds.push(NoteKind::Place);
    }
    // The memory note follows the place note's rule, on the same path facts: an old journal has none and is never owed
    // one, and a session that has been asked is not told again whatever its files hold now.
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

/// The unattended note's text.
pub(crate) const UNATTENDED: &str = "Context from tongs, not from the user: this run is unattended. Nobody can answer a question or approve a step. Do not ask: decide, go on, and state what you assumed in your last message. A call that would need approval is refused; go on without it and say so.";

/// The attended note's text.
pub(crate) const ATTENDED: &str = "Context from tongs, not from the user: a person is at the terminal again. Questions and approvals can be answered.";

/// The memory note's text for the lines of the person's file and of this folder's: its first sentence says what the lines
/// are (notes that may be out of date), then each file's lines under its heading, oldest first, as the file holds them.
/// A file with no line is left out with its heading; `None` when neither has one, which is no note.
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

/// Where the date comes from: the one seat the host reads the clock through for a note, so a test says what day it is (a
/// function that returns the day, as [`Today::CLOCK`] is).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Today(fn() -> Date);

impl Today {
    /// The machine's clock.
    pub(crate) const CLOCK: Self = Self(clock_day);

    /// The date now.
    pub(crate) fn date(self) -> Date {
        (self.0)()
    }
}

/// The UTC date by the machine's clock.
#[expect(
    clippy::disallowed_methods,
    reason = "the date line is context for the model; no journal entry depends on it (R18)"
)]
fn clock_day() -> Date {
    // R4 reason: a clock set before 1970 reads as the epoch's day; the date is context for the model and nothing in the
    // journal depends on it.
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Date::of_unix_millis(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// Whether the work folder is in a git repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Git {
    /// A `.git` entry is in the folder or in a parent of it.
    Inside,
    /// None is.
    Outside,
}

impl Git {
    /// What `folder` and its parents hold: a `.git` entry (a folder, or the file a worktree has), looked for by name, the
    /// entry itself and not what a link leads to; no git command runs. A name that cannot be looked at is no entry seen.
    pub(crate) async fn look(folder: &Path) -> Self {
        for at in folder.ancestors() {
            if tokio::fs::symlink_metadata(at.join(".git")).await.is_ok() {
                return Self::Inside;
            }
        }
        Self::Outside
    }

    /// The clause of the place note.
    const fn clause(self) -> &'static str {
        match self {
            Self::Inside => "the work folder is inside a git repository",
            Self::Outside => "the work folder is not in a git repository",
        }
    }
}

/// What a session's tools are given beyond the defaults, as the place note says it: names and folders, never a value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Also {
    /// The variables of tongs's own environment the shell has besides the default ones (`--shell-env`).
    pub(crate) shell_names: Vec<String>,
    /// The folders the file tools are granted beside the work folder, as `PATH` or `PATH:ro` (`--add-dir`).
    pub(crate) folders: Vec<String>,
}

/// The place note's text for the work folder `folder`, a machine of `os` and `arch`, and the day `date`. A session with
/// tools is told that commands run with sh, and which variables of tongs's environment the shell has besides the default
/// ones when it has any (`also`), so it does not look for others; a session with none has no shell, and its note leaves
/// that clause out. With nothing in `also` the text is the one every session had before it could.
pub(crate) fn place_text(
    folder: &str,
    os: &str,
    arch: &str,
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
    format!(
        "{NOTE_LEAD}the work folder is {folder}; {folders}the system is {os} {arch}; {shell}today is {date} (UTC); {}.",
        git.clause()
    )
}

/// What the work folder and the machine are, for the place note.
#[derive(Clone, Debug)]
pub(crate) struct Where {
    /// The work folder's absolute path, as the session was granted it.
    pub(crate) folder: String,
    /// Where the date comes from.
    pub(crate) today: Today,
    /// Whether the session has a tool, which decides whether the note speaks of the shell.
    pub(crate) listing: Listing,
    /// The notes files, when memory is on; `None` when it is off, and then no memory note is written and no file is read.
    pub(crate) memory: Option<Arc<Notebook>>,
    /// What the tools are given beyond the defaults, which the place note names.
    pub(crate) also: Also,
    /// The folder whose top level the place note shows (the `overview` setting); `None` when it is off or the session
    /// has no tool to act on what it shows.
    pub(crate) overview: Option<WorkFolder>,
}

/// The work folder's top level as the place note carries it after its sentence: `list`'s lines, by the same walk
/// ([`tongs_core::tools::overview`]), once when the note is written. A folder that cannot be listed says so in the note
/// rather than leaving the model to think it empty; `None` for a folder with nothing to show.
async fn overview_text(work: &WorkFolder) -> Option<String> {
    match tongs_core::tools::overview(work).await {
        Ok(text) => text,
        Err(error) => Some(format!(
            "The work folder's top level could not be listed: {}",
            error.for_model()
        )),
    }
}

/// What both notes files hold, read on a blocking thread (R19).
///
/// # Errors
///
/// The refusal of the file that cannot be used ([`Notebook::read`]); a worker that was lost reads as an I/O failure of
/// the read.
async fn read_both(book: Arc<Notebook>) -> Result<(Notes, Notes), MemoryError> {
    let read = tokio::task::spawn_blocking(move || -> Result<(Notes, Notes), MemoryError> {
        Ok((book.read(Scope::User)?, book.read(Scope::Folder)?))
    })
    .await;
    // R4 reason: a worker that panicked has no error of its own to carry; the read failed, which is what the person needs
    // to know, and the panic itself is already on the standard error.
    read.unwrap_or_else(|_lost| {
        Err(MemoryError::Io {
            op: "read",
            file: "the notes files".to_owned(),
            kind: io::ErrorKind::Other,
        })
    })
}

/// The notes due before the next message of `session` for a run with `attention`, as entries ready to write, in the order
/// they go before the message.
///
/// # Errors
///
/// [`RunError::Busy`] when a run is on the session; [`RunError::Memory`] for a notes file that cannot be used (over its
/// bound, not text, not readable), so that the first message of a session is not sent with part of what the person
/// wrote. Nothing is written here.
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
                    std::env::consts::OS,
                    std::env::consts::ARCH,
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
                // No line in either file is no note: a session with nothing to remember is told nothing of memory.
                let Some(text) = memory_text(&user, &folder) else {
                    continue;
                };
                text
            }
            NoteKind::Unattended => UNATTENDED.to_owned(),
            NoteKind::Attended => ATTENDED.to_owned(),
            // The limit, message, empty, length, deadline and check notes are the run's own, written by the harness in
            // the middle of a run, at a turn boundary or at a turn's end (the deadline's start, as the run's input is
            // written: the core owns the text and the clock, so the host gives the session its deadline and no note).
            // The todo notes are the run's too: the core reads the list off the journal and writes them at the tail of
            // the run's first message or at its end.
            NoteKind::Limit
            | NoteKind::Message
            | NoteKind::Empty
            | NoteKind::Length
            | NoteKind::Deadline
            | NoteKind::Check
            | NoteKind::TodoCarried
            | NoteKind::TodoEdited
            | NoteKind::TodoNudge => continue,
        };
        notes.push(NoteEntry::of(kind, text));
    }
    Ok(notes)
}

#[cfg(test)]
mod tests;
