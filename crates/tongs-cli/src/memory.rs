//! Memory in the binary (design §7.7): where the notes files are, the notebook a session is given, the words of the listing
//! `tongs memory` and `/memory` print, and `tongs memory` itself.
//!
//! The files are plain text the person owns: `<state dir>/memory/user.md` for every folder and
//! `<state dir>/memory/projects/<key>.md` for one work folder, the key being the one that names the folder's prompt
//! history. Whether memory is on is a setting ([`crate::config::Memory`]); off, no notebook is made, so nothing below
//! reads or writes a file. The state directory is one of the places the model's shell commands are kept out of
//! ([`tongs_core::tools::Protected`]), so the notes files are changed by the `remember` and `forget` tools, by the person's
//! editor, and by nothing else.

use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;

use tongs_core::memory::{Day, MemoryError, Notebook, Notes, Places, Scope};
use tongs_core::store::HistoryKey;
use tongs_core::tools::HeldEnv;

use crate::app::{Env, Here, Process};
use crate::args::MemoryArgs;
use crate::chat::{self, editor};
use crate::civil::Date;
use crate::config::Memory;
use crate::exit::Exit;
use crate::failure::Failure;
use crate::launch::person_command;
use crate::printed::{as_written, inert};
use crate::situation::Today;
use crate::state_dir;

/// The folder of the notes files, in the state directory.
pub(crate) const DIR: &str = "memory";

/// What cannot be done with the notes files: one of them is unusable, or the person's editor cannot be run on one.
#[derive(Debug)]
pub(crate) enum Failed {
    /// A notes file or its folder cannot be read, made or written.
    Notes(MemoryError),
    /// No editor is named, or the variable that names one cannot be read as a command.
    Editor(editor::Refusal),
    /// The editor's program could not be started.
    EditorStart { program: String, error: io::Error },
    /// The editor ended with a failure: what the file holds is what the editor left.
    EditorEnded { program: String, status: ExitStatus },
}

impl fmt::Display for Failed {
    /// `<name>: <what> — <next step>`, the words of the refusal that came with it where it has them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Notes(error) => error.fmt(f),
            Self::Editor(editor::Refusal { reason, next_step }) => {
                write!(f, "{reason} — {next_step}")
            }
            Self::EditorStart { program, error } => write!(
                f,
                "editor_failed: {} could not be started: {error} — check that VISUAL or EDITOR names a program you may run",
                inert(program)
            ),
            Self::EditorEnded { program, status } => write!(
                f,
                "editor_failed: {} ended with {status} — the file is as the editor left it; run `tongs memory` to read it",
                inert(program)
            ),
        }
    }
}

impl std::error::Error for Failed {}

/// The notebook of a session in the work folder `folder`, when memory is `on`: the person's file and this folder's in
/// `state`'s memory folder, a line saved by it dated by `today`. Off, none: nothing then reads or writes a notes file.
pub(crate) fn notebook_of(
    memory: Memory,
    state: &Path,
    folder: &str,
    today: Today,
) -> Option<Arc<Notebook>> {
    match memory {
        Memory::Off => None,
        Memory::On => Some(Arc::new(Notebook::new(
            places_of(state, folder),
            Arc::new(move || day_of(today.date())),
        ))),
    }
}

/// Where the notes files of the work folder `folder` are, under the state directory `state`.
fn places_of(state: &Path, folder: &str) -> Places {
    Places::of(&state.join(DIR), &HistoryKey::of_folder(folder))
}

/// The day a note is dated with: the UTC date of the clock; `None` for a year a date of four digits cannot hold.
fn day_of(date: Date) -> Option<Day> {
    Day::new(u16::try_from(date.year).ok()?, date.month, date.day)
}

/// What the person reads of the two notes files: each file's words and path, then its lines as the file holds them,
/// or `no notes`. Blocking file reads (R19): the chat reads it on a blocking thread.
///
/// # Errors
///
/// The file that cannot be read ([`MemoryError::NotText`], [`MemoryError::Io`]); a file over its bound is shown, so that
/// the person can see what to cut.
pub(crate) fn listing(places: &Places) -> Result<String, MemoryError> {
    let mut sections = Vec::new();
    for scope in Scope::ALL {
        let notes = Notes::read(places.file(scope))?;
        let lines = if notes.is_empty() {
            "no notes".to_owned()
        } else {
            notes
                .lines()
                .map(|line| as_written(line.as_str()).into_owned())
                .collect::<Vec<_>>()
                .join("\n")
        };
        sections.push(format!(
            "notes {scope}: {}\n{lines}\n",
            inert(&places.shown(scope))
        ));
    }
    Ok(sections.join("\n"))
}

/// Runs `tongs memory`: prints the two files, or with `--edit` runs the person's editor on one.
///
/// # Errors
///
/// [`Failure::StateDir`] or the work folder's refusal ([`chat::work_folder`]); [`Failure::Memory`] for a file that cannot
/// be read, for no editor, or for an editor that cannot be started or ends with a failure; [`Failure::Output`] when the
/// listing cannot be written.
pub(crate) fn command(
    args: &MemoryArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let state = state_dir::resolve(process.os, args.state_dir.as_deref(), env)
        .map_err(Failure::StateDir)?;
    let chosen = chat::work_folder(args.work.as_deref(), here, &[])?;
    let root = chosen
        .folder()
        .roots()
        .into_iter()
        .next()
        .unwrap_or_default();
    let places = places_of(&state, &root);
    if args.edit {
        let scope = if args.user {
            Scope::User
        } else {
            Scope::Folder
        };
        edit(&places, scope, env, &process.person)?;
        return Ok(Exit::Ok);
    }
    let text = listing(&places).map_err(|error| Failure::Memory(Failed::Notes(error)))?;
    out.write_all(text.as_bytes()).map_err(Failure::Output)?;
    Ok(Exit::Ok)
}

/// Runs the person's editor (`VISUAL`, else `EDITOR`: [`editor::Editor`]) on the file of `scope`, with its folder made.
/// The editor owns the terminal until it ends; no shell runs its command.
fn edit(places: &Places, scope: Scope, env: Env<'_>, person: &HeldEnv) -> Result<(), Failure> {
    let editor = editor::Editor::of(env("VISUAL"), env("EDITOR"));
    let line = editor
        .command()
        .map_err(|refusal| Failure::Memory(Failed::Editor(refusal)))?;
    let file = places
        .prepare(scope)
        .map_err(|error| Failure::Memory(Failed::Notes(error)))?;
    let status = person_command(person, line.program())
        .args(line.arguments())
        .arg(file)
        .status()
        .map_err(|error| {
            Failure::Memory(Failed::EditorStart {
                program: line.program().to_owned(),
                error,
            })
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(Failure::Memory(Failed::EditorEnded {
            program: line.program().to_owned(),
            status,
        }))
    }
}

#[cfg(test)]
mod tests;
