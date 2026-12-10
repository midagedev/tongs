//! The line a chat ends with, naming the command that opens its session again.
//!
//! The rule: the command opens the session the way this chat did, typed where the person now is. It is
//! `tongs chat --session ID`, then `--work FOLDER` when the chat ran with `--work` (the folder it granted, quoted for the
//! shell when it needs it), then `--here` when this chat opened the session with `--here` and it is still the session
//! open at the end. A session made here, found by `-c` or chosen in the list belongs to the work folder, so it needs no
//! `--here`; one that `--here` opened does not, and the command without the flag would be refused where it is typed.

use std::fmt;

use tongs_core::ids::SessionId;

use crate::args::Placing;
use crate::printed::{Shell, argument};

/// The command that opens `session` again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resume<'a> {
    /// The session open at the end.
    pub(crate) session: SessionId,
    /// The work folder, when the chat was given `--work`; none when it worked in the current directory.
    pub(crate) work: Option<&'a str>,
    /// `HereAnyway` when `session` is the one this chat opened with `--here`; else `OnlyHere`.
    pub(crate) placing: Placing,
    /// The shell the person types it in.
    pub(crate) shell: Shell,
}

impl<'a> Resume<'a> {
    /// The line for a chat that opened `first` the way `placed` says and ended with `last` open: a session chosen in
    /// the list in between is the work folder's own, so `--here` is repeated only when `last` is still `first`.
    pub(crate) fn after(
        last: SessionId,
        first: SessionId,
        placed: Placing,
        work: Option<&'a str>,
        shell: Shell,
    ) -> Self {
        let placing = if last == first {
            placed
        } else {
            Placing::OnlyHere
        };
        Self {
            session: last,
            work,
            placing,
            shell,
        }
    }
}

impl Resume<'_> {
    /// The command, as it is typed.
    fn command(&self) -> String {
        let mut command = format!("tongs chat --session {}", self.session);
        if let Some(work) = self.work {
            command.push_str(" --work ");
            command.push_str(&argument(work, self.shell));
        }
        match self.placing {
            Placing::HereAnyway => command.push_str(" --here"),
            Placing::OnlyHere => {}
        }
        command
    }
}

impl fmt::Display for Resume<'_> {
    /// The line: the session's id, then the command in backticks.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "session {}: resume it with `{}`",
            self.session,
            self.command()
        )
    }
}

#[cfg(test)]
mod tests;
