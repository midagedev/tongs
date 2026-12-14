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

pub(crate) const DIR: &str = "memory";

#[derive(Debug)]
pub(crate) enum Failed {
    Notes(MemoryError),
    Editor(editor::Refusal),
    EditorStart { program: String, error: io::Error },
    EditorEnded { program: String, status: ExitStatus },
}

impl fmt::Display for Failed {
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

fn places_of(state: &Path, folder: &str) -> Places {
    Places::of(&state.join(DIR), &HistoryKey::of_folder(folder))
}

fn day_of(date: Date) -> Option<Day> {
    Day::new(u16::try_from(date.year).ok()?, date.month, date.day)
}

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
