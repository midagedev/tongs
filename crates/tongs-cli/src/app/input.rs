//! The prompt of `tongs run -p`: the text typed after the flag, and the standard input that goes with it when it is not
//! a terminal, so that `git diff | tongs run -p "review this"` asks about the diff.
//!
//! Standard input is read only for a prompt, to its end, up to [`STDIN_LIMIT`] bytes; a run of a script never reads it.
//! Whether it is a terminal is a fact of the process, found once where the process is ([`Input::host`]) and handed in,
//! so everything below it runs on a byte slice in a test.
//!
//! The text of the prompt is the typed text, then a blank line, then the piped text, each as it is. Either may be
//! missing (`-p ""` with a pipe is the pipe alone), but not both: a [`Prompt`] is never blank, and only
//! [`Prompt::compose`] makes one.

use std::fmt;
use std::io::{self, IsTerminal, Read};

use crate::exit::Exit;

/// The most bytes of standard input that are read; more is refused.
// PIN(2026-12-10): design value [d]. 1 MiB is about 256k tokens at 4 bytes a token [u: the ratio varies], above the
// window of any model tongs is run against today, so a longer input could not be sent anyway; the bound is there so
// that a runaway pipe (`yes | tongs run -p ...`) ends by name and not by memory.
pub(crate) const STDIN_LIMIT: u64 = 1 << 20;

/// What stands between the typed text and the piped text.
const SEPARATOR: &str = "\n\n";

/// Standard input as the process has it.
pub(crate) enum Input<'a> {
    /// A terminal: a person is at the keyboard, and it is never read (the prompt is the flag's).
    Terminal,
    /// Anything else (a pipe, a file, the null device): read to its end when a prompt is given.
    Piped(Box<dyn Read + 'a>),
}

impl Input<'static> {
    /// This process's standard input.
    pub(crate) fn host() -> Self {
        let stdin = io::stdin();
        if stdin.is_terminal() {
            Self::Terminal
        } else {
            Self::Piped(Box::new(stdin))
        }
    }
}

/// The user's turn of `tongs run -p`: not blank, from the typed text and the piped text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prompt(String);

impl Prompt {
    /// The prompt of `typed` and, unless `input` is a terminal, of everything `input` holds.
    ///
    /// # Errors
    ///
    /// [`Error::Read`], [`Error::TooLarge`] or [`Error::NotUtf8`] for the standard input; [`Error::Empty`] when
    /// neither the typed text nor the input holds anything but blank space.
    pub(crate) fn compose(typed: &str, input: Input<'_>) -> Result<Self, Error> {
        let piped = match input {
            Input::Terminal => String::new(),
            Input::Piped(mut stream) => read_text(&mut stream)?,
        };
        Self::join(typed, &piped)
    }

    /// The prompt of two texts, either of which may be blank but not both.
    fn join(typed: &str, piped: &str) -> Result<Self, Error> {
        match (typed.trim().is_empty(), piped.trim().is_empty()) {
            (true, true) => Err(Error::Empty),
            (true, false) => Ok(Self(piped.to_owned())),
            (false, true) => Ok(Self(typed.to_owned())),
            // One blank line between them, whether or not the typed text ended its own line.
            (false, false) => Ok(Self(format!(
                "{}{SEPARATOR}{piped}",
                typed.trim_end_matches(['\n', '\r'])
            ))),
        }
    }

    /// The text of the user's turn.
    pub(crate) fn into_text(self) -> String {
        self.0
    }
}

/// `stream` read to its end as UTF-8 text, refused above [`STDIN_LIMIT`] bytes.
fn read_text(stream: &mut dyn Read) -> Result<String, Error> {
    // One byte past the limit tells a stream of exactly the limit from a longer one without reading all of the latter.
    let mut bytes = Vec::new();
    stream
        .take(STDIN_LIMIT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(Error::Read)?;
    if u64::try_from(bytes.len()).is_ok_and(|read| read > STDIN_LIMIT) {
        return Err(Error::TooLarge);
    }
    String::from_utf8(bytes).map_err(|error| Error::NotUtf8 {
        valid_up_to: error.utf8_error().valid_up_to(),
    })
}

/// Why `tongs run -p` has no prompt to run.
#[derive(Debug)]
pub(crate) enum Error {
    /// Neither the typed text nor standard input holds anything but blank space.
    Empty,
    /// Standard input cannot be read.
    Read(io::Error),
    /// Standard input holds more than [`STDIN_LIMIT`] bytes.
    TooLarge,
    /// Standard input is not UTF-8; `valid_up_to` is the offset of the first bad byte.
    NotUtf8 { valid_up_to: usize },
}

impl Error {
    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Empty => "empty_prompt",
            Self::Read(_) => "stdin_unreadable",
            Self::TooLarge => "stdin_too_large",
            Self::NotUtf8 { .. } => "stdin_not_utf8",
        }
    }

    /// The exit code: an empty prompt is a command line that says nothing to ask; the input that is not text, or too
    /// much, is a bad script (the prompt is the script of this run); the input that cannot be read is one that cannot
    /// be opened.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Empty => Exit::Usage,
            Self::Read(_) => Exit::NoScript,
            Self::TooLarge | Self::NotUtf8 { .. } => Exit::BadScript,
        }
    }
}

impl fmt::Display for Error {
    /// `<name>: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        match self {
            Self::Empty => f.write_str(
                "the prompt is empty: -p has no text, and standard input holds none — write the question after -p, or pipe the text in",
            ),
            Self::Read(error) => write!(
                f,
                "standard input cannot be read: {error} — check what is piped in, or run it with `< /dev/null`"
            ),
            Self::TooLarge => write!(
                f,
                "standard input holds more than {STDIN_LIMIT} bytes, and tongs does not cut it — pipe less of it (a diff of fewer files, `head`)"
            ),
            Self::NotUtf8 { valid_up_to } => write!(
                f,
                "standard input is not UTF-8 text (the first bad byte is at offset {valid_up_to}) — pipe text, not a binary file"
            ),
        }
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests;
