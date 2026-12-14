use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::app::project::{Name, Project};
use crate::args::ProjectFile;
use crate::exit::Exit;
use crate::language::Language;

pub(crate) const DEFAULT_SENTENCE: &str = "Answer in the user's language.";

pub(crate) const CORE: &str = include_str!("system/core.md");

pub(crate) const CORE_TELLING: &str = concat!(
    include_str!("system/core.md"),
    "\n",
    include_str!("system/outbox.md")
);

#[cfg(test)]
pub(crate) const OUTBOX: &str = include_str!("system/outbox.md");

pub(crate) const NO_TOOLS: &str = include_str!("system/no_tools.md");

pub(crate) const PROJECT_JOIN: &str = "\n\n# Project instructions (from AGENTS.md)\n\n";

pub(crate) const CLAUDE_JOIN: &str = "\n\n# Project instructions (from CLAUDE.md)\n\n";

pub(crate) const fn project_join(name: Name) -> &'static str {
    match name {
        Name::Agents => PROJECT_JOIN,
        Name::Claude => CLAUDE_JOIN,
    }
}

// PIN(2026-12-12): design value. A replacement text rides in the header of every request of the
// session; 16 KiB is about 4k tokens at 4 bytes a token [u: the ratio varies with the tokenizer and the language], half
// of the project file's limit, which comes after it. A text that long is a manual, not instructions.
pub(crate) const FILE_LIMIT: u64 = 16 * 1024;

pub(crate) const DEFAULT_WORD: &str = "default";

pub(crate) const NONE_WORD: &str = "none";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Default,
    None,
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EmptySource;

impl Source {
    pub(crate) fn parse(text: &str) -> Result<Self, EmptySource> {
        match text {
            "" => Err(EmptySource),
            DEFAULT_WORD => Ok(Self::Default),
            NONE_WORD => Ok(Self::None),
            path => Ok(Self::File(PathBuf::from(path))),
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str(DEFAULT_WORD),
            Self::None => f.write_str(NONE_WORD),
            Self::File(path) => write!(f, "{}", path.display()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listing {
    Tools,
    Telling,
    NoTools,
}

impl Listing {
    pub(crate) fn of(names: &[String]) -> Self {
        if names.is_empty() {
            Self::NoTools
        } else if names.iter().any(|name| name == crate::mail::TELL) {
            Self::Telling
        } else {
            Self::Tools
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Replacement {
    path: PathBuf,
    text: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Choice<'a> {
    pub(crate) project: ProjectFile,
    pub(crate) system: &'a Source,
    pub(crate) language: Option<&'a Language>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Base {
    Default,
    Nothing,
    File(Replacement),
}

impl Base {
    pub(crate) fn read(source: &Source) -> Result<Self, FileError> {
        match source {
            Source::Default => Ok(Self::Default),
            Source::None => Ok(Self::Nothing),
            Source::File(path) => read_file(path).map(Self::File),
        }
    }

    pub(crate) fn carry(&self) -> Carry {
        match self {
            Self::Default => Carry::Replaces,
            Self::Nothing => Carry::Nothing("the system setting is none"),
            Self::File(file) if file.text.trim().is_empty() => {
                Carry::Nothing("the system file is blank")
            }
            Self::File(_) => Carry::Appends,
        }
    }

    fn chosen(&self, tools: Listing, language: Option<&Language>) -> Option<String> {
        let text = match self {
            Self::Default => match tools {
                Listing::Tools => CORE,
                Listing::Telling => CORE_TELLING,
                Listing::NoTools => NO_TOOLS,
            },
            Self::Nothing => return None,
            Self::File(file) => file.text.as_str(),
        };
        let text = text.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            return None;
        }
        let Some(language) = language else {
            return Some(text.to_owned());
        };
        let sentence = language.sentence();
        Some(match self {
            Self::Default if text.contains(DEFAULT_SENTENCE) => {
                text.replacen(DEFAULT_SENTENCE, &sentence, 1)
            }
            Self::Default | Self::File(_) | Self::Nothing => format!("{text}\n{sentence}"),
        })
    }
}

pub(crate) const LANGUAGE_IGNORED: &str = "language_ignored";

fn not_sent(language: &Language, why: &str) -> String {
    format!(
        "{language} is not sent, because {why} and the language is a sentence of the system text"
    )
}

pub(crate) fn reopened_row(language: &Language) -> String {
    format!(
        "{LANGUAGE_IGNORED}: --language {language} is not used, because a session that is opened again keeps the language it was made with"
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Carry {
    Replaces,
    Appends,
    Nothing(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    pub(crate) from: String,
    pub(crate) bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    base: Base,
    project: Project,
    language: Option<Language>,
    skills: Option<(String, usize)>,
}

impl Parts {
    pub(crate) const fn new(base: Base, project: Project, language: Option<Language>) -> Self {
        Self {
            base,
            project,
            language,
            skills: None,
        }
    }

    pub(crate) fn with_skills(mut self, block: Option<String>, count: usize) -> Self {
        self.skills = block.filter(|_| count > 0).map(|text| (text, count));
        self
    }

    pub(crate) fn project_notice(&self) -> Option<String> {
        self.project.notice()
    }

    pub(crate) fn carry(&self) -> Option<Carry> {
        self.language.as_ref().map(|_| self.base.carry())
    }

    pub(crate) fn language_notice(&self) -> Option<String> {
        let language = self.language.as_ref()?;
        Some(match self.base.carry() {
            Carry::Replaces | Carry::Appends => format!("reply language: {language}"),
            Carry::Nothing(why) => format!("reply language: {}", not_sent(language, why)),
        })
    }

    pub(crate) fn language_ignored(&self) -> Option<String> {
        let language = self.language.as_ref()?;
        match self.base.carry() {
            Carry::Replaces | Carry::Appends => None,
            Carry::Nothing(why) => Some(format!("{LANGUAGE_IGNORED}: {}", not_sent(language, why))),
        }
    }

    pub(crate) fn text(&self, tools: Listing) -> Option<String> {
        let chosen = self.base.chosen(tools, self.language.as_ref());
        let project = self.project.system_text();
        let join = self.project.name().map_or(PROJECT_JOIN, project_join);
        let prefix = match (chosen, project) {
            (Some(chosen), Some(project)) => Some(format!("{chosen}{join}{project}")),
            (Some(chosen), None) => Some(chosen),
            (None, project) => project,
        };
        let skills = (tools != Listing::NoTools)
            .then_some(self.skills.as_ref())
            .flatten();
        match (prefix, skills) {
            (Some(prefix), Some((block, _))) => {
                let sep = skills_sep(&prefix);
                Some(format!("{prefix}{sep}{block}"))
            }
            (Some(prefix), None) => Some(prefix),
            (None, Some((block, _))) => Some(block.clone()),
            (None, None) => None,
        }
    }

    pub(crate) fn pieces(&self, tools: Listing) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let project = self.project.system_text();
        let language = self.language.as_ref();
        let chosen = self.base.chosen(tools, language);
        let mut prefix_tail: Option<&str> = None;
        if let Some(chosen) = chosen.as_deref() {
            let appended = match (&self.base, language) {
                (Base::File(_), Some(language)) => Some(1 + language.sentence().len()),
                _ => None,
            };
            let from = match &self.base {
                Base::Default => {
                    let tools = match tools {
                        Listing::Tools => "default text (built in, for a session with tools)",
                        Listing::Telling => {
                            "default text (built in, for a session with tools and an outbox)"
                        }
                        Listing::NoTools => "default text (built in, for a session with no tools)",
                    };
                    match language {
                        Some(language) => format!(
                            "{tools}, with its sentence on the language replaced by the one for the reply language {language}"
                        ),
                        None => tools.to_owned(),
                    }
                }
                Base::File(file) => format!("replacement text (file {})", file.path.display()),
                Base::Nothing => String::new(),
            };
            pieces.push(Piece {
                from,
                bytes: chosen.len() - appended.unwrap_or(0),
            });
            if let (Some(bytes), Some(language)) = (appended, language) {
                pieces.push(Piece {
                    from: format!("reply language sentence for {language} (built in, a last line)"),
                    bytes,
                });
            }
            if project.is_some() {
                pieces.push(Piece {
                    from: "project heading (built in)".to_owned(),
                    bytes: self.project.name().map_or(PROJECT_JOIN, project_join).len(),
                });
            }
            prefix_tail = Some(chosen);
        }
        if let (Some(project), Some(path)) = (project.as_deref(), self.project.path()) {
            pieces.push(Piece {
                from: format!("project file {}", path.display()),
                bytes: project.len(),
            });
            prefix_tail = Some(project);
        }
        if tools != Listing::NoTools
            && let Some((block, count)) = &self.skills
        {
            let sep_len = prefix_tail.map_or(0, |tail| skills_sep(tail).len());
            pieces.push(Piece {
                from: format!("skills ({count})"),
                bytes: sep_len + block.len(),
            });
        }
        pieces
    }
}

fn skills_sep(prefix: &str) -> &'static str {
    if prefix.ends_with("\n\n") {
        ""
    } else if prefix.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

fn read_file(path: &Path) -> Result<Replacement, FileError> {
    let at = || path.to_path_buf();
    match fs::metadata(path) {
        Ok(found) if found.is_file() => {}
        Ok(_) => return Err(FileError::NotAFile { path: at() }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(FileError::Missing { path: at() });
        }
        Err(error) => return Err(FileError::Unreadable { path: at(), error }),
    }
    let file = File::open(path).map_err(|error| FileError::Unreadable { path: at(), error })?;
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| FileError::Unreadable { path: at(), error })?;
    if u64::try_from(bytes.len()).is_ok_and(|read| read > FILE_LIMIT) {
        return Err(FileError::TooLarge { path: at() });
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(Replacement { path: at(), text }),
        Err(error) => Err(FileError::NotUtf8 {
            path: at(),
            valid_up_to: error.utf8_error().valid_up_to(),
        }),
    }
}

#[derive(Debug)]
pub(crate) enum FileError {
    Missing { path: PathBuf },
    NotAFile { path: PathBuf },
    Unreadable { path: PathBuf, error: io::Error },
    TooLarge { path: PathBuf },
    NotUtf8 { path: PathBuf, valid_up_to: usize },
}

impl FileError {
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Missing { .. } => "system_file_missing",
            Self::NotAFile { .. } => "system_file_not_a_file",
            Self::Unreadable { .. } => "system_file_unreadable",
            Self::TooLarge { .. } => "system_file_too_large",
            Self::NotUtf8 { .. } => "system_file_not_utf8",
        }
    }

    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Missing { .. }
            | Self::NotAFile { .. }
            | Self::Unreadable { .. }
            | Self::TooLarge { .. }
            | Self::NotUtf8 { .. } => Exit::Config,
        }
    }

    pub(crate) fn says(&self) -> String {
        let (what, fix) = match self {
            Self::Missing { path } => (
                format!("{} is not there", path.display()),
                "create it, or give the path of a file that is there".to_owned(),
            ),
            Self::NotAFile { path } => (
                format!("{} is not a file", path.display()),
                "give the path of a file".to_owned(),
            ),
            Self::Unreadable { path, error } => (
                format!("{} cannot be read: {error}", path.display()),
                "check its permissions".to_owned(),
            ),
            Self::TooLarge { path } => (
                format!(
                    "{} is longer than {FILE_LIMIT} bytes, and tongs does not cut it",
                    path.display()
                ),
                "shorten it".to_owned(),
            ),
            Self::NotUtf8 { path, valid_up_to } => (
                format!(
                    "{} is not UTF-8 text (the first bad byte is at offset {valid_up_to})",
                    path.display()
                ),
                "save it as UTF-8".to_owned(),
            ),
        };
        format!(
            "{}: {what} — {fix}, or set `system` to {DEFAULT_WORD} or {NONE_WORD} (the flag --system, or the config file's key `system`)",
            self.name()
        )
    }
}

#[cfg(test)]
mod tests;
