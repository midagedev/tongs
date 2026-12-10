//! The script format of `tongs run --script` (design §15.3), parsed with named, line-numbered errors.
//!
//! One directive a line. Blank lines and lines whose first non-blank character is `#` are skipped. A directive is a
//! lowercase word, then its text, which runs to the end of the line: the blanks after the word are not part of it, `\n`
//! stands for a newline and `\\` for a backslash, and every other backslash is an error. A trailing carriage return is
//! dropped, so a script written on Windows reads the same.
//!
//! | directive | meaning |
//! |---|---|
//! | `system TEXT` | the header's system text, once, before the first run |
//! | `settings JSON` | the render settings (`chat_template_kwargs`), once, before the first run |
//! | `user TEXT` | a run with this input |
//! | `cancel N` | the next run is cancelled by its token after `N` text or reasoning deltas |
//! | `resume` | a run that sends the path's last request again (`resume_run`) |
//!
//! This module reads text and knows nothing of the command line, the files or the harness (the name of the file the
//! text came from is only carried along, to say where a run came from): a host that runs scripts some other way (the
//! live gate) reads the same type. `tongs run -p` makes the same type from one prompt ([`Script::prompt`]), so a prompt
//! is played by the code that plays a script.

use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use tongs_core::wire::RenderSettings;

/// Each directive: its word, the argument it takes (empty for none) and what it does. `--help` prints this table.
pub(crate) const DIRECTIVES: [(&str, &str, &str); 5] = [
    (
        "system",
        "TEXT",
        "the system text, once, before the first user or resume",
    ),
    (
        "settings",
        "JSON",
        "the render settings object (chat_template_kwargs), once, before the first user or resume",
    ),
    ("user", "TEXT", "a run with this input"),
    (
        "cancel",
        "N",
        "the next run is cancelled by its token after N text or reasoning deltas",
    ),
    (
        "resume",
        "",
        "a run that sends the last request again (the path must end in a user or tool entry)",
    ),
];

/// What a run starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    /// A `user` line: this text, with its escapes read.
    User(String),
    /// A `resume` line.
    Resume,
}

/// One line of a script file: where a run's directive is, and what a `cancel` before it said. Only a line of a script
/// file can be preceded by a `cancel`, so only a line holds one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptLine {
    /// The script file the line is in, as it was named on the command line.
    pub(crate) script: PathBuf,
    /// The line the run's directive is on, counted from 1.
    pub(crate) number: usize,
    /// The deltas after which the token fires, when a `cancel` line named some.
    pub(crate) cancel_after: Option<NonZeroU32>,
}

impl fmt::Display for ScriptLine {
    /// `script FILE, line N`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "script {}, line {}", self.script.display(), self.number)
    }
}

/// Where a run comes from, as one value: what a refusal that ends it points to, and what that source can say about the
/// run. A script file's line knows its file, so no run can name a file and a prompt together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    /// A line of a script file. Boxed so that the places a failure carries stay small (the line holds the file's name).
    Line(Box<ScriptLine>),
    /// The one prompt of `tongs run --prompt`.
    Prompt,
}

impl Place {
    /// The deltas after which the run's token fires: what a `cancel` line before it said, and nothing for a prompt.
    pub(crate) const fn cancel_after(&self) -> Option<NonZeroU32> {
        match self {
            Self::Line(line) => line.cancel_after,
            Self::Prompt => None,
        }
    }
}

impl fmt::Display for Place {
    /// Where the run is, as a refusal says it: `script FILE, line N`, or `the prompt`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Line(line) => fmt::Display::fmt(line, f),
            Self::Prompt => f.write_str("the prompt"),
        }
    }
}

/// One run of the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    /// Where the run comes from.
    pub(crate) at: Place,
    /// What the run starts from.
    pub(crate) input: Input,
}

/// A parsed script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    /// The system text the session starts with: a script file's `system` line, or the project file's text for a prompt,
    /// when there is one.
    pub(crate) system: Option<String>,
    /// The render settings, when the script gave them.
    pub(crate) settings: Option<RenderSettings>,
    /// The runs, in order; at least one.
    pub(crate) runs: Vec<Run>,
}

impl Script {
    /// The script of one prompt: one run of `text` as the user's turn, `system` as the session's system text, no
    /// settings and no `cancel`.
    pub(crate) fn prompt(text: String, system: Option<String>) -> Self {
        Self {
            system,
            settings: None,
            runs: vec![Run {
                at: Place::Prompt,
                input: Input::User(text),
            }],
        }
    }
}

/// Why a script is not one `tongs run` can run. Every variant but `Empty` carries the line it was found on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScriptError {
    /// The first word of a line is not a directive.
    UnknownDirective { line: usize, word: String },
    /// A directive that takes text has none.
    MissingText {
        line: usize,
        directive: &'static str,
    },
    /// `system` after a run, or a second `system`.
    SystemOutOfPlace { line: usize, after_run: bool },
    /// `settings` after a run, or a second `settings`.
    SettingsOutOfPlace { line: usize, after_run: bool },
    /// The `settings` text is not a JSON object on one line.
    BadSettings { line: usize, cause: String },
    /// `cancel` without a count of 1 or more.
    BadCancel { line: usize, given: String },
    /// `resume` with text after it.
    ResumeTakesNothing { line: usize, given: String },
    /// `cancel` that no run follows: the next directive that runs is another `cancel`, or there is none.
    CancelWithoutRun { line: usize },
    /// `resume` before any `user`: the path holds nothing to send again.
    ResumeFirst { line: usize },
    /// A backslash followed by anything but `n` or a backslash.
    BadEscape { line: usize, found: char },
    /// A backslash that ends the line.
    TrailingBackslash { line: usize },
    /// The script has no `user` or `resume` line.
    Empty,
}

impl ScriptError {
    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::UnknownDirective { .. } => "unknown_directive",
            Self::MissingText { .. } => "missing_text",
            Self::SystemOutOfPlace { .. } => "system_out_of_place",
            Self::SettingsOutOfPlace { .. } => "settings_out_of_place",
            Self::BadSettings { .. } => "bad_settings",
            Self::BadCancel { .. } => "bad_cancel",
            Self::ResumeTakesNothing { .. } => "resume_takes_nothing",
            Self::CancelWithoutRun { .. } => "cancel_without_run",
            Self::ResumeFirst { .. } => "resume_first",
            Self::BadEscape { .. } => "bad_escape",
            Self::TrailingBackslash { .. } => "trailing_backslash",
            Self::Empty => "empty_script",
        }
    }

    /// The line the error is on; `None` for a script that holds no run.
    pub(crate) const fn line(&self) -> Option<usize> {
        match self {
            Self::UnknownDirective { line, .. }
            | Self::MissingText { line, .. }
            | Self::SystemOutOfPlace { line, .. }
            | Self::SettingsOutOfPlace { line, .. }
            | Self::BadSettings { line, .. }
            | Self::BadCancel { line, .. }
            | Self::ResumeTakesNothing { line, .. }
            | Self::CancelWithoutRun { line }
            | Self::ResumeFirst { line }
            | Self::BadEscape { line, .. }
            | Self::TrailingBackslash { line } => Some(*line),
            Self::Empty => None,
        }
    }

    /// What is wrong, in one clause.
    pub(crate) fn what(&self) -> String {
        match self {
            Self::UnknownDirective { word, .. } => {
                format!("`{word}` is not a directive")
            }
            Self::MissingText { directive, .. } => format!("`{directive}` has no text"),
            Self::SystemOutOfPlace {
                after_run: true, ..
            } => "`system` comes after a user or resume line".to_owned(),
            Self::SystemOutOfPlace {
                after_run: false, ..
            } => "`system` was already given".to_owned(),
            Self::SettingsOutOfPlace {
                after_run: true, ..
            } => "`settings` comes after a user or resume line".to_owned(),
            Self::SettingsOutOfPlace {
                after_run: false, ..
            } => "`settings` was already given".to_owned(),
            Self::BadSettings { cause, .. } => {
                format!("the settings are not a JSON object ({cause})")
            }
            Self::BadCancel { given, .. } => {
                format!("`cancel {given}` is not a count of 1 or more")
            }
            Self::ResumeTakesNothing { given, .. } => {
                format!("`resume` takes no text, got `{given}`")
            }
            Self::CancelWithoutRun { .. } => {
                "this `cancel` has no user or resume line after it".to_owned()
            }
            Self::ResumeFirst { .. } => {
                "`resume` comes before any user line, so nothing can be sent again".to_owned()
            }
            Self::BadEscape { found, .. } => format!("`\\{found}` is not an escape"),
            Self::TrailingBackslash { .. } => "the line ends in a backslash".to_owned(),
            Self::Empty => "the script has no user or resume line".to_owned(),
        }
    }

    /// What to do about it.
    pub(crate) fn next_step(&self) -> &'static str {
        match self {
            Self::UnknownDirective { .. } => {
                "the directives are system, settings, user, cancel and resume (tongs run --help)"
            }
            Self::MissingText { .. } => "write the text after the word, on the same line",
            Self::SystemOutOfPlace {
                after_run: true, ..
            } => "move `system` above the first user line",
            Self::SystemOutOfPlace {
                after_run: false, ..
            } => "keep one `system` line",
            Self::SettingsOutOfPlace {
                after_run: true, ..
            } => "move `settings` above the first user line",
            Self::SettingsOutOfPlace {
                after_run: false, ..
            } => "keep one `settings` line",
            Self::BadSettings { .. } => {
                "write the object on one line, e.g. settings {\"enable_thinking\": false}"
            }
            Self::BadCancel { .. } => "write the number of deltas, e.g. cancel 3",
            Self::ResumeTakesNothing { .. } => "write `resume` alone on its line",
            Self::CancelWithoutRun { .. } => "put a user or resume line after it, or remove it",
            Self::ResumeFirst { .. } => "put a user line first",
            Self::BadEscape { .. } => "write \\n for a newline and \\\\ for a backslash",
            Self::TrailingBackslash { .. } => "write \\\\ for a backslash, or \\n for a newline",
            Self::Empty => "add a line such as `user Hello`",
        }
    }
}

impl fmt::Display for ScriptError {
    /// `<name>: line N: <what> — <next step>`, or without the line for a script that holds no run.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        if let Some(line) = self.line() {
            write!(f, "line {line}: ")?;
        }
        write!(f, "{} — {}", self.what(), self.next_step())
    }
}

impl std::error::Error for ScriptError {}

/// The text of a directive with its escapes read.
fn unescape(text: &str, line: usize) -> Result<String, ScriptError> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(found) => return Err(ScriptError::BadEscape { line, found }),
            None => return Err(ScriptError::TrailingBackslash { line }),
        }
    }
    Ok(out)
}

/// What the parse has so far.
struct Draft {
    /// The script file the text is of.
    script: PathBuf,
    system: Option<String>,
    settings: Option<RenderSettings>,
    runs: Vec<Run>,
    /// A `cancel` waiting for its run: its line and its count.
    pending: Option<(usize, NonZeroU32)>,
}

impl Draft {
    fn new(script: &Path) -> Self {
        Self {
            script: script.to_path_buf(),
            system: None,
            settings: None,
            runs: Vec::new(),
            pending: None,
        }
    }

    fn line(&mut self, number: usize, raw: &str) -> Result<(), ScriptError> {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return Ok(());
        }
        let (word, rest) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        let rest = rest.trim_start();
        match word {
            "system" => self.system(number, rest),
            "settings" => self.settings(number, rest),
            "user" => self.user(number, rest),
            "cancel" => self.cancel(number, rest),
            "resume" => self.resume(number, rest),
            other => Err(ScriptError::UnknownDirective {
                line: number,
                word: other.to_owned(),
            }),
        }
    }

    fn system(&mut self, line: usize, rest: &str) -> Result<(), ScriptError> {
        if self.system.is_some() || !self.runs.is_empty() {
            return Err(ScriptError::SystemOutOfPlace {
                line,
                after_run: !self.runs.is_empty(),
            });
        }
        if rest.is_empty() {
            return Err(ScriptError::MissingText {
                line,
                directive: "system",
            });
        }
        self.system = Some(unescape(rest, line)?);
        Ok(())
    }

    fn settings(&mut self, line: usize, rest: &str) -> Result<(), ScriptError> {
        if self.settings.is_some() || !self.runs.is_empty() {
            return Err(ScriptError::SettingsOutOfPlace {
                line,
                after_run: !self.runs.is_empty(),
            });
        }
        if rest.is_empty() {
            return Err(ScriptError::MissingText {
                line,
                directive: "settings",
            });
        }
        let text = unescape(rest, line)?;
        let settings =
            RenderSettings::from_json(&text).map_err(|cause| ScriptError::BadSettings {
                line,
                cause: cause.to_string(),
            })?;
        self.settings = Some(settings);
        Ok(())
    }

    fn user(&mut self, line: usize, rest: &str) -> Result<(), ScriptError> {
        if rest.is_empty() {
            return Err(ScriptError::MissingText {
                line,
                directive: "user",
            });
        }
        let text = unescape(rest, line)?;
        self.run(line, Input::User(text));
        Ok(())
    }

    fn resume(&mut self, line: usize, rest: &str) -> Result<(), ScriptError> {
        if !rest.is_empty() {
            return Err(ScriptError::ResumeTakesNothing {
                line,
                given: rest.to_owned(),
            });
        }
        if !self
            .runs
            .iter()
            .any(|run| matches!(run.input, Input::User(_)))
        {
            return Err(ScriptError::ResumeFirst { line });
        }
        self.run(line, Input::Resume);
        Ok(())
    }

    fn cancel(&mut self, line: usize, rest: &str) -> Result<(), ScriptError> {
        let count = rest
            .parse::<u32>()
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or_else(|| ScriptError::BadCancel {
                line,
                given: rest.to_owned(),
            })?;
        if let Some((earlier, _)) = self.pending {
            return Err(ScriptError::CancelWithoutRun { line: earlier });
        }
        self.pending = Some((line, count));
        Ok(())
    }

    fn run(&mut self, line: usize, input: Input) {
        let cancel_after = self.pending.take().map(|(_, count)| count);
        self.runs.push(Run {
            at: Place::Line(Box::new(ScriptLine {
                script: self.script.clone(),
                number: line,
                cancel_after,
            })),
            input,
        });
    }

    fn finish(self) -> Result<Script, ScriptError> {
        if let Some((line, _)) = self.pending {
            return Err(ScriptError::CancelWithoutRun { line });
        }
        if self.runs.is_empty() {
            return Err(ScriptError::Empty);
        }
        Ok(Script {
            system: self.system,
            settings: self.settings,
            runs: self.runs,
        })
    }
}

/// Reads the script `text` of the file `script`, whose name every run carries to say where it came from.
///
/// # Errors
///
/// The first [`ScriptError`] in line order; a `cancel` with no run after it is reported at its own line.
pub(crate) fn parse(script: &Path, text: &str) -> Result<Script, ScriptError> {
    let mut draft = Draft::new(script);
    for (index, raw) in text.lines().enumerate() {
        draft.line(index + 1, raw)?;
    }
    draft.finish()
}

#[cfg(test)]
mod tests;
