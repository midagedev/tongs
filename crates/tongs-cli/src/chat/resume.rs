use std::path::Path;

use tongs_core::ids::SessionId;

use crate::args::Placing;
use crate::printed::{Shell, argument};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Placement {
    work: Option<String>,
    config: Option<String>,
    state_dir: Option<String>,
}

impl Placement {
    pub(crate) fn new(
        work: Option<String>,
        config: Option<&Path>,
        state_dir: Option<&Path>,
    ) -> Self {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        Self {
            work,
            config: config.map(text),
            state_dir: state_dir.map(text),
        }
    }

    pub(crate) fn configured(&self, config: Option<&Path>) -> Self {
        Self::new(
            self.work.clone(),
            config,
            self.state_dir.as_deref().map(Path::new),
        )
    }

    pub(crate) fn words(&self, placing: Placing) -> Vec<Word> {
        let mut words: Vec<Word> = [
            ("--work", &self.work),
            ("--config", &self.config),
            ("--state-dir", &self.state_dir),
        ]
        .into_iter()
        .filter_map(|(flag, value)| value.clone().map(|value| Word::valued(flag, value)))
        .collect();
        match placing {
            Placing::HereAnyway => words.push(Word::Bare("--here")),
            Placing::OnlyHere => {}
        }
        words
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Word {
    Bare(&'static str),
    Apart(&'static str, String),
    Attached(&'static str, String),
}

impl Word {
    pub(crate) fn valued(flag: &'static str, value: String) -> Self {
        if value.starts_with("--") {
            Self::Attached(flag, value)
        } else {
            Self::Apart(flag, value)
        }
    }

    pub(crate) fn into_arguments(self) -> Vec<String> {
        match self {
            Self::Bare(flag) => vec![flag.to_owned()],
            Self::Apart(flag, value) => vec![flag.to_owned(), value],
            Self::Attached(flag, value) => vec![format!("{flag}={value}")],
        }
    }

    fn printed(&self, shell: Shell) -> String {
        match self {
            Self::Bare(flag) => (*flag).to_owned(),
            Self::Apart(flag, value) => format!("{flag} {}", argument(value, shell)),
            Self::Attached(flag, value) => format!("{flag}={}", argument(value, shell)),
        }
    }
}

pub(crate) fn chooses(session: SessionId, engine: Option<&str>) -> Vec<Word> {
    let mut words = vec![Word::Apart("--session", session.to_string())];
    words.extend(engine.map(|name| Word::Attached("--engine", name.to_owned())));
    words
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resume<'a> {
    pub(crate) session: SessionId,
    pub(crate) engine: Option<&'a str>,
    pub(crate) placement: &'a Placement,
    pub(crate) placing: Placing,
    pub(crate) shell: Shell,
}

impl<'a> Resume<'a> {
    pub(crate) fn after(
        last: SessionId,
        first: SessionId,
        placed: Placing,
        engine: Option<&'a str>,
        placement: &'a Placement,
        shell: Shell,
    ) -> Self {
        Self {
            session: last,
            engine,
            placement,
            placing: placing_of(last, first, placed),
            shell,
        }
    }
}

pub(crate) fn placing_of(open: SessionId, first: SessionId, placed: Placing) -> Placing {
    if open == first {
        placed
    } else {
        Placing::OnlyHere
    }
}

impl Resume<'_> {
    const HEAD: &'static str = "resume this session with:";

    pub(crate) fn rows(&self, cols: u16) -> Vec<String> {
        let printed = |words: &[Word]| -> Vec<String> {
            words.iter().map(|word| word.printed(self.shell)).collect()
        };
        let mut atoms = vec![
            "tongs chat".to_owned(),
            printed(&chooses(self.session, self.engine)).join(" "),
        ];
        atoms.extend(printed(&self.placement.words(self.placing)));
        let mut rows = vec![Self::HEAD.to_owned()];
        rows.extend(continued(&atoms, usize::from(cols), self.shell));
        rows
    }
}

const fn continuation(shell: Shell) -> char {
    match shell {
        Shell::Posix => '\\',
        Shell::PowerShell => '`',
    }
}

// WHY: cut only between arguments, each row but the last ending in the shell's continuation, a copy is the command.
fn continued(atoms: &[String], cols: usize, shell: Shell) -> Vec<String> {
    let whole = atoms.join(" ");
    if cols == 0 || whole.chars().count() <= cols {
        return vec![whole];
    }
    let room = cols.saturating_sub(2);
    let mut rows: Vec<String> = Vec::new();
    let mut row = String::new();
    for piece in atoms
        .iter()
        .flat_map(|atom| pieces(atom, room.saturating_sub(2)))
    {
        let lead = if rows.is_empty() { 0 } else { 2 };
        let gap = usize::from(!row.is_empty());
        if !row.is_empty() && lead + row.chars().count() + gap + piece.chars().count() > room {
            ended(&mut rows, &mut row, Some(shell));
        }
        if !row.is_empty() {
            row.push(' ');
        }
        row.push_str(piece);
    }
    ended(&mut rows, &mut row, None);
    rows
}

fn ended(rows: &mut Vec<String>, row: &mut String, goes_on: Option<Shell>) {
    let lead = if rows.is_empty() { "" } else { "  " };
    let tail = goes_on.map_or_else(String::new, |shell| format!(" {}", continuation(shell)));
    rows.push(format!("{lead}{row}{tail}"));
    row.clear();
}

// WHY: a flag and its value split at the one space between them; `--flag=value` is one word, and a space in it is in the
// value's quotes.
fn pieces(atom: &str, room: usize) -> Vec<&str> {
    match atom.split_once(' ') {
        Some((flag, value)) if !flag.contains('=') && atom.chars().count() > room => {
            vec![flag, value]
        }
        _ => vec![atom],
    }
}

#[cfg(test)]
mod tests;
