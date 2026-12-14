use std::fmt;
use std::io::{self, IsTerminal, Read};

use crate::exit::Exit;

// PIN(2026-12-10): design value [d]. 1 MiB is about 256k tokens at 4 bytes a token [u: the ratio varies], above the
// window of any model tongs is run against today, so a longer input could not be sent anyway; the bound is there so
// that a runaway pipe (`yes | tongs run -p ...`) ends by name and not by memory.
pub(crate) const STDIN_LIMIT: u64 = 1 << 20;

const SEPARATOR: &str = "\n\n";

pub(crate) enum Input<'a> {
    Terminal,
    Piped(Box<dyn Read + 'a>),
}

impl Input<'static> {
    pub(crate) fn host() -> Self {
        let stdin = io::stdin();
        if stdin.is_terminal() {
            Self::Terminal
        } else {
            Self::Piped(Box::new(stdin))
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prompt(String);

impl Prompt {
    pub(crate) fn compose(typed: &str, input: Input<'_>) -> Result<Self, Error> {
        let piped = match input {
            Input::Terminal => String::new(),
            Input::Piped(mut stream) => read_text(&mut stream)?,
        };
        Self::join(typed, &piped)
    }

    fn join(typed: &str, piped: &str) -> Result<Self, Error> {
        match (typed.trim().is_empty(), piped.trim().is_empty()) {
            (true, true) => Err(Error::Empty),
            (true, false) => Ok(Self(piped.to_owned())),
            (false, true) => Ok(Self(typed.to_owned())),
            (false, false) => Ok(Self(format!(
                "{}{SEPARATOR}{piped}",
                typed.trim_end_matches(['\n', '\r'])
            ))),
        }
    }

    pub(crate) fn into_text(self) -> String {
        self.0
    }
}

fn read_text(stream: &mut dyn Read) -> Result<String, Error> {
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

#[derive(Debug)]
pub(crate) enum Error {
    Empty,
    Read(io::Error),
    TooLarge,
    NotUtf8 { valid_up_to: usize },
}

impl Error {
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Empty => "empty_prompt",
            Self::Read(_) => "stdin_unreadable",
            Self::TooLarge => "stdin_too_large",
            Self::NotUtf8 { .. } => "stdin_not_utf8",
        }
    }

    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Empty => Exit::Usage,
            Self::Read(_) => Exit::NoScript,
            Self::TooLarge | Self::NotUtf8 { .. } => Exit::BadScript,
        }
    }
}

impl fmt::Display for Error {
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
