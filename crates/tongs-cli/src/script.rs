use std::fmt;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use tongs_core::wire::RenderSettings;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    User(String),
    Resume,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ScriptLine {
    pub(crate) script: PathBuf,
    pub(crate) number: usize,
    pub(crate) cancel_after: Option<NonZeroU32>,
}

impl fmt::Display for ScriptLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "script {}, line {}", self.script.display(), self.number)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Line(Box<ScriptLine>),
    Prompt,
}

impl Place {
    pub(crate) const fn cancel_after(&self) -> Option<NonZeroU32> {
        match self {
            Self::Line(line) => line.cancel_after,
            Self::Prompt => None,
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Line(line) => fmt::Display::fmt(line, f),
            Self::Prompt => f.write_str("the prompt"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) at: Place,
    pub(crate) input: Input,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) system: Option<String>,
    pub(crate) settings: Option<RenderSettings>,
    pub(crate) runs: Vec<Run>,
}

impl Script {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ScriptError {
    UnknownDirective {
        line: usize,
        word: String,
    },
    MissingText {
        line: usize,
        directive: &'static str,
    },
    SystemOutOfPlace {
        line: usize,
        after_run: bool,
    },
    SettingsOutOfPlace {
        line: usize,
        after_run: bool,
    },
    BadSettings {
        line: usize,
        cause: String,
    },
    BadCancel {
        line: usize,
        given: String,
    },
    ResumeTakesNothing {
        line: usize,
        given: String,
    },
    CancelWithoutRun {
        line: usize,
    },
    ResumeFirst {
        line: usize,
    },
    BadEscape {
        line: usize,
        found: char,
    },
    TrailingBackslash {
        line: usize,
    },
    Empty,
}

impl ScriptError {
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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        if let Some(line) = self.line() {
            write!(f, "line {line}: ")?;
        }
        write!(f, "{} — {}", self.what(), self.next_step())
    }
}

impl std::error::Error for ScriptError {}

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

struct Draft {
    script: PathBuf,
    system: Option<String>,
    settings: Option<RenderSettings>,
    runs: Vec<Run>,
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

pub(crate) fn parse(script: &Path, text: &str) -> Result<Script, ScriptError> {
    let mut draft = Draft::new(script);
    for (index, raw) in text.lines().enumerate() {
        draft.line(index + 1, raw)?;
    }
    draft.finish()
}

#[cfg(test)]
mod tests;
