//! The system text of a new session (design §7.6): what never changes in a session, fixed when the session is made and
//! kept in its header. This module owns every byte of it.
//!
//! ```text
//! system text = chosen text  [ + "\n\n# Project instructions (from AGENTS.md)\n\n" + the project file's text ]
//! ```
//!
//! - The chosen text comes from the `system` setting ([`Source`]; the config file's key `system` and the flag `--system`,
//!   the flag winning): `default`, the built-in text of [`Listing::Tools`] sessions ([`CORE`]) or of sessions with no tool
//!   at all ([`NO_TOOLS`]); `none`, no text; or a path, a text file that replaces the default text.
//! - Trailing newlines of the chosen text are cut; the join is exactly as written above. A project file that is only
//!   blank space adds nothing, and neither does a missing or skipped one. With `none` and a project file, the system text
//!   is the project file as it is, as it was before there was a default text.
//! - A file of the setting is read once, when a session is made, before any request: a name that is not there, a name
//!   that is not a file, a file that cannot be read, one over [`FILE_LIMIT`] bytes and one that is not UTF-8 are refused
//!   by name ([`FileError`], exit 78), never cut and never replaced by the default.
//! - Nothing here reads the clock, the folder or the environment: no date, path, mode, engine fact or grant is in the
//!   system text. What is true only now is a note (`crate::situation`).
//! - A session that is opened again keeps the header it was made with: [`Parts`] is built only where a new session is.
//! - The reply language (`crate::language`, the flag `--language` and the config file's `language`) is decided here, once,
//!   with the rest of the text. Unset, no byte moves. Set, it is one sentence ([`Language::sentence`]): in the built-in
//!   text it takes the place of [`DEFAULT_SENTENCE`]; after a text file of the person's own it is a last line, on a line
//!   of its own, and the file's words are not touched; with `none`, or a file that is blank, the system text has no text
//!   of its own to carry it and it adds nothing ([`Carry`]).
//!
//! The two built-in texts are the files `system/core.md` and `system/no_tools.md`, embedded with `include_str!`; a test
//! pins their byte length and digest and a ceiling on the first.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::app::project::{Name, Project};
use crate::args::ProjectFile;
use crate::exit::Exit;
use crate::language::Language;

/// The sentence of both built-in texts that says which language to answer in; with a reply language set, it is the one
/// that [`Language::sentence`] replaces.
pub(crate) const DEFAULT_SENTENCE: &str = "Answer in the user's language.";

/// The default text of a session with at least one tool.
pub(crate) const CORE: &str = include_str!("system/core.md");

/// The default text of a session with the `tell` tool: [`CORE`], and after it the paragraph of `system/outbox.md`, which a
/// session without an outbox never carries (its prefix is [`CORE`]'s alone).
pub(crate) const CORE_TELLING: &str = concat!(
    include_str!("system/core.md"),
    "\n",
    include_str!("system/outbox.md")
);

/// The paragraph of `system/outbox.md` alone, for its pin.
#[cfg(test)]
pub(crate) const OUTBOX: &str = include_str!("system/outbox.md");

/// The default text of a session with no tool: `--no-tools` (and so no MCP server either), and `tongs run -p`.
pub(crate) const NO_TOOLS: &str = include_str!("system/no_tools.md");

/// What comes between the chosen text and the project file's text when the file is the folder's `AGENTS.md`: the bytes
/// every session with one has had since the file was first read, so a request of such a session does not move.
pub(crate) const PROJECT_JOIN: &str = "\n\n# Project instructions (from AGENTS.md)\n\n";

/// What comes between the chosen text and the project file's text when the file is the folder's `CLAUDE.md`, read
/// because the folder has no `AGENTS.md`: the same heading, naming the file the text came from.
pub(crate) const CLAUDE_JOIN: &str = "\n\n# Project instructions (from CLAUDE.md)\n\n";

/// The heading between the chosen text and the text of the project file that was read under `name`.
pub(crate) const fn project_join(name: Name) -> &'static str {
    match name {
        Name::Agents => PROJECT_JOIN,
        Name::Claude => CLAUDE_JOIN,
    }
}

/// The most bytes of a file the `system` setting names; a longer file is refused.
// PIN(2026-12-12): design value. A replacement text rides in the header of every request of the
// session; 16 KiB is about 4k tokens at 4 bytes a token [u: the ratio varies with the tokenizer and the language], half
// of the project file's limit, which comes after it. A text that long is a manual, not instructions.
pub(crate) const FILE_LIMIT: u64 = 16 * 1024;

/// The word of the setting for the built-in default text.
pub(crate) const DEFAULT_WORD: &str = "default";

/// The word of the setting for no text of its own.
pub(crate) const NONE_WORD: &str = "none";

/// The `system` setting as one closed choice, parsed where the text comes in (the flag, the config file's key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The built-in default text, by whether the session has a tool.
    Default,
    /// No text of its own: the project file alone, or nothing.
    None,
    /// A text file that replaces the default text. Relative to the folder `tongs` was started in.
    File(PathBuf),
}

/// A `system` value that is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EmptySource;

impl Source {
    /// The choice `text` names: exactly [`DEFAULT_WORD`] or [`NONE_WORD`] is the word, anything else is a path (a file
    /// named `none` is written `./none`).
    ///
    /// # Errors
    ///
    /// [`EmptySource`] for the empty text, which names nothing.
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
    /// The setting as it is written: the word, or the path as given.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str(DEFAULT_WORD),
            Self::None => f.write_str(NONE_WORD),
            Self::File(path) => write!(f, "{}", path.display()),
        }
    }
}

/// Whether a session has a tool, which picks the default text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Listing {
    /// At least one tool: a built-in one or an MCP server's.
    Tools,
    /// Tools, and `tell` among them: the session has an outbox, and its default text says what it is for.
    Telling,
    /// None: the model only talks.
    NoTools,
}

impl Listing {
    /// Whether the session that lists `names` has a tool, and whether `tell` is one.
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

/// A text file the setting names, read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Replacement {
    path: PathBuf,
    text: String,
}

/// What a new session's system text is chosen by: whether the project file is read, the `system` setting and the reply
/// language.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Choice<'a> {
    /// Whether the project file is looked for.
    pub(crate) project: ProjectFile,
    /// The setting, as the flag or the config file gave it (the default when neither did).
    pub(crate) system: &'a Source,
    /// The reply language, as the flag or the config file gave it; `None` when neither did.
    pub(crate) language: Option<&'a Language>,
}

/// What the chosen text is, once the setting is read: the file is read before a session is made, so a bad one stops
/// the start before any request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Base {
    /// The built-in text.
    Default,
    /// No text of its own.
    Nothing,
    /// The file's text.
    File(Replacement),
}

impl Base {
    /// What `source` makes of the chosen text; a file is read here.
    ///
    /// # Errors
    ///
    /// [`FileError`] for a file that cannot be used. Blocking file IO, done before the runtime starts (R19).
    pub(crate) fn read(source: &Source) -> Result<Self, FileError> {
        match source {
            Source::Default => Ok(Self::Default),
            Source::None => Ok(Self::Nothing),
            Source::File(path) => read_file(path).map(Self::File),
        }
    }

    /// How a reply language reaches the text this choice makes. It depends on the choice alone: a session with tools and
    /// one with none have the same sentence in their built-in text.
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

    /// The text of this choice for a session with `tools` and the reply `language`, without its trailing newlines;
    /// `None` for no text. With no language, the text as it always was.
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
            // A built-in text that somehow lacked the default sentence would still say the language: a test holds that
            // both have it, and this arm keeps the setting from being dropped if one ever did not.
            Self::Default if text.contains(DEFAULT_SENTENCE) => {
                text.replacen(DEFAULT_SENTENCE, &sentence, 1)
            }
            Self::Default | Self::File(_) | Self::Nothing => format!("{text}\n{sentence}"),
        })
    }
}

/// The name of the row that says a reply language was given and is not sent: the line `tongs config` writes, and the
/// row a `tongs run` says on its standard error.
pub(crate) const LANGUAGE_IGNORED: &str = "language_ignored";

/// Why `language` is not sent: `why` is what the system text lacks.
fn not_sent(language: &Language, why: &str) -> String {
    format!(
        "{language} is not sent, because {why} and the language is a sentence of the system text"
    )
}

/// The row a run says on its standard error when `--language` is given to a session that is opened again (`--session`,
/// `-c`): the header it was made with is in its journal and is not made again, so the flag has nowhere to go.
pub(crate) fn reopened_row(language: &Language) -> String {
    format!(
        "{LANGUAGE_IGNORED}: --language {language} is not used, because a session that is opened again keeps the language it was made with"
    )
}

/// How a reply language reaches a session's system text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Carry {
    /// It takes the place of the built-in text's default sentence.
    Replaces,
    /// It is a last line after the person's own text file.
    Appends,
    /// The text has none of its own to carry it, and the language adds nothing; the reason is said in a phrase.
    Nothing(&'static str),
}

/// One part of a system text, for the line `tongs config --system` writes of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Piece {
    /// Where the bytes come from, in words.
    pub(crate) from: String,
    /// How many bytes it adds.
    pub(crate) bytes: usize,
}

/// What a new session's system text is made of: the chosen text, the reply language, the project file and the
/// discovered Agent Skills block, read before the session is made.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Parts {
    base: Base,
    project: Project,
    language: Option<Language>,
    /// The `# Skills` system block and how many skills it lists; `None` when skills are off or none were found.
    skills: Option<(String, usize)>,
}

impl Parts {
    /// The parts a new session has. `language` is the reply language the flag or the config file gave, which a caller
    /// that has no such setting (a `-p` run, whose text a measurement pins) passes as `None`.
    pub(crate) const fn new(base: Base, project: Project, language: Option<Language>) -> Self {
        Self {
            base,
            project,
            language,
            skills: None,
        }
    }

    /// Attaches the `# Skills` block (listing `count` skills) to be appended after the project file in sessions that
    /// have tools; `None` or `count == 0` leaves the system text unchanged.
    pub(crate) fn with_skills(mut self, block: Option<String>, count: usize) -> Self {
        self.skills = block.filter(|_| count > 0).map(|text| (text, count));
        self
    }

    /// What the person is told of which project file the session was made from, where it is not the plain case
    /// ([`Project::notice`]).
    pub(crate) fn project_notice(&self) -> Option<String> {
        self.project.notice()
    }

    /// How the reply language reaches the text, where one is set.
    pub(crate) fn carry(&self) -> Option<Carry> {
        self.language.as_ref().map(|_| self.base.carry())
    }

    /// What the person is told of the reply language, where one is set: that the session was told it, or why it was not.
    pub(crate) fn language_notice(&self) -> Option<String> {
        let language = self.language.as_ref()?;
        Some(match self.base.carry() {
            Carry::Replaces | Carry::Appends => format!("reply language: {language}"),
            Carry::Nothing(why) => format!("reply language: {}", not_sent(language, why)),
        })
    }

    /// The row a run says on its standard error when the reply language it was given is not sent: [`LANGUAGE_IGNORED`],
    /// then why. `None` where the language is sent, or none is set.
    pub(crate) fn language_ignored(&self) -> Option<String> {
        let language = self.language.as_ref()?;
        match self.base.carry() {
            Carry::Replaces | Carry::Appends => None,
            Carry::Nothing(why) => Some(format!("{LANGUAGE_IGNORED}: {}", not_sent(language, why))),
        }
    }

    /// The system text of a new session that lists `tools`: the chosen text, the project file and, when tools are
    /// listed and skills were discovered, the `# Skills` block joined as the module says. `None` when there is no text
    /// at all, and then the session has no system message.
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

    /// The parts [`Parts::text`] is made of, in order, each with its byte length: they add up to the text's length.
    pub(crate) fn pieces(&self, tools: Listing) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let project = self.project.system_text();
        let language = self.language.as_ref();
        let chosen = self.base.chosen(tools, language);
        let mut prefix_tail: Option<&str> = None;
        if let Some(chosen) = chosen.as_deref() {
            // A language after a file's text is a part of its own: the newline and the sentence.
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

/// The blank-line separator between `prefix` and the `# Skills` block.
fn skills_sep(prefix: &str) -> &'static str {
    if prefix.ends_with("\n\n") {
        ""
    } else if prefix.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

/// Reads the file at `path`, checked: a file (a name is looked at before it is opened, as the project file's is: opening
/// a named pipe waits for a writer), at most [`FILE_LIMIT`] bytes, UTF-8.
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
    // One byte past the limit: enough to tell a file of exactly the limit from a longer one, without reading a file that
    // is far longer than that.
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

/// Why a file the `system` setting names cannot be used.
///
/// It has no `Display`: [`FileError::says`] writes the refusal, so a caller cannot show less than the name and the step.
#[derive(Debug)]
pub(crate) enum FileError {
    /// There is no file of that name.
    Missing { path: PathBuf },
    /// The name is there but is not a file (a folder, a pipe).
    NotAFile { path: PathBuf },
    /// The file cannot be opened or read.
    Unreadable { path: PathBuf, error: io::Error },
    /// The file is longer than [`FILE_LIMIT`] bytes.
    TooLarge { path: PathBuf },
    /// The file is not UTF-8; `valid_up_to` is the offset of the first bad byte.
    NotUtf8 { path: PathBuf, valid_up_to: usize },
}

impl FileError {
    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Missing { .. } => "system_file_missing",
            Self::NotAFile { .. } => "system_file_not_a_file",
            Self::Unreadable { .. } => "system_file_unreadable",
            Self::TooLarge { .. } => "system_file_too_large",
            Self::NotUtf8 { .. } => "system_file_not_utf8",
        }
    }

    /// The exit code: the setting is a setting of the person's, so a file it names that cannot be used is the code for a
    /// setting that does not fit.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Missing { .. }
            | Self::NotAFile { .. }
            | Self::Unreadable { .. }
            | Self::TooLarge { .. }
            | Self::NotUtf8 { .. } => Exit::Config,
        }
    }

    /// The refusal: `<name>: <what> — <next step>`. The step is the file's own fix and then the way out: the setting's
    /// two words, or another path.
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
