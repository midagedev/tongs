//! The notes a run writes before its message (design §7.6): what is true only now, said to the model once as a note of
//! the journal, never in the system text ([`crate::system`]). The bytes sent are the bytes stored, so the prefix never
//! moves.
//!
//! - **place**: once per session, before the first message of the first run: the work folder, the platform, the date and
//!   whether the folder is in a git repository.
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

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use tongs_core::entry::{NOTE_LEAD, NoteEntry, NoteKind};
use tongs_core::run::{PathNotes, RunError, Session};

use crate::civil::Date;
use crate::system::Listing;

/// Who the run has, as the host knows it: the run's input a note depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Attention {
    /// A person is at the terminal: the chat.
    Attended,
    /// Nobody can answer or approve: `tongs run`.
    Unattended,
}

/// The note kinds due before the message of a run with `attention`, in the order they are written: the place note, then the
/// note of who is there. The one place the rule is written.
pub(crate) fn due(told: &PathNotes, attention: Attention) -> Vec<NoteKind> {
    let mut kinds = Vec::new();
    // Once per session, with the first message: a path that holds a message already has had its first run.
    if !told.has(NoteKind::Place) && !told.asked() {
        kinds.push(NoteKind::Place);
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

/// The place note's text for the work folder `folder`, a machine of `os` and `arch`, and the day `date`. A session with
/// tools is told that commands run with sh; a session with none has no shell, and its note leaves that clause out.
pub(crate) fn place_text(
    folder: &str,
    os: &str,
    arch: &str,
    date: Date,
    git: Git,
    listing: Listing,
) -> String {
    let shell = match listing {
        Listing::Tools => "commands run with sh; ",
        Listing::NoTools => "",
    };
    format!(
        "{NOTE_LEAD}the work folder is {folder}; the system is {os} {arch}; {shell}today is {date} (UTC); {}.",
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
}

/// The notes due before the next message of `session` for a run with `attention`, as entries ready to write, in the order
/// they go before the message.
///
/// # Errors
///
/// [`RunError::Busy`] when a run is on the session; nothing is written here.
pub(crate) async fn notes(
    session: &Session,
    here: &Where,
    attention: Attention,
) -> Result<Vec<NoteEntry>, RunError> {
    let kinds = due(&session.path_notes()?, attention);
    let mut notes = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let text = match kind {
            NoteKind::Place => place_text(
                &here.folder,
                std::env::consts::OS,
                std::env::consts::ARCH,
                here.today.date(),
                Git::look(Path::new(&here.folder)).await,
                here.listing,
            ),
            NoteKind::Unattended => UNATTENDED.to_owned(),
            NoteKind::Attended => ATTENDED.to_owned(),
            // The limit note is the run's own, written by the harness when the last turn comes.
            NoteKind::Limit => continue,
        };
        notes.push(NoteEntry { note: kind, text });
    }
    Ok(notes)
}

#[cfg(test)]
mod tests;
