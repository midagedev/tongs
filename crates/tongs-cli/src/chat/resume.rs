//! The command a chat prints that starts a chat like itself: the line it ends with, naming the command that opens its
//! session again, on the engine the chat ended on when it moved to another with `/model NAME`.
//!
//! One rule builds it ([`Placement::starts`]): the command is `tongs chat`, then what it chooses (`--session ID`, and
//! `--engine=NAME` after a move), then the flags that placed the chat it is printed by, typed where the person now is: `--work
//! FOLDER` when the chat ran with `--work` (the folder it granted), `--config FILE` and `--state-dir DIR` when it was
//! given them (the config file whose engines it used and the state directory whose sessions it kept, which the command
//! typed elsewhere would not otherwise find), each value quoted for the shell when it needs it. The line a chat ends with
//! adds `--here` when this chat opened the session with `--here` and it is still the session open at the end. A session
//! made here, found by `-c` or chosen in the list belongs to the work folder, so it needs no `--here`; one that `--here`
//! opened does not, and the command without the flag would be refused where it is typed.

use std::fmt;
use std::path::Path;

use tongs_core::ids::SessionId;

use crate::args::Placing;
use crate::printed::{Shell, argument};

/// The flags that placed a chat, as it was started: what every command that starts a chat like it repeats.
///
/// A `--config` or `--state-dir` path is repeated as it was typed, so a relative one is relative to where the chat was
/// started (where the line a chat ends with is typed); one that is not UTF-8 is written with its replacement characters,
/// as every path this binary prints is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Placement {
    /// The work folder, when the chat was given `--work`: the folder it granted, as `--work` repeats it. None when it
    /// worked in the current directory.
    work: Option<String>,
    /// `--config FILE`, when given.
    config: Option<String>,
    /// `--state-dir DIR`, when given.
    state_dir: Option<String>,
}

impl Placement {
    /// The placement of a chat given `--work` (`work`: the folder it granted), `--config` and `--state-dir`.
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

    /// The command that starts a chat like this one, as it is typed in `shell`: `tongs chat`, then `chooses` (what the
    /// command opens, already one or two words of the command: `--session ID`, `--engine=NAME`), then the flags that
    /// placed this chat, then `--here` when `placing` says the session `chooses` is not the work folder's own.
    pub(crate) fn starts(&self, chooses: &str, placing: Placing, shell: Shell) -> String {
        let mut command = format!("tongs chat {chooses}");
        for (flag, value) in [
            ("--work", &self.work),
            ("--config", &self.config),
            ("--state-dir", &self.state_dir),
        ] {
            if let Some(value) = value {
                command.push(' ');
                command.push_str(flag);
                // A value the parser would take for the next flag (it starts with `--`) is only read as a value
                // attached to its flag.
                command.push(if value.starts_with("--") { '=' } else { ' ' });
                command.push_str(&argument(value, shell));
            }
        }
        match placing {
            Placing::HereAnyway => command.push_str(" --here"),
            Placing::OnlyHere => {}
        }
        command
    }

    /// The flag that chooses engine `name` of the config file, as `starts` takes it in its `chooses`. The name is attached
    /// to its flag (`--engine=NAME`): a name may start with `--`, and the parser reads `--engine --x` as a flag with no
    /// value but `--engine=--x` as the engine `--x`.
    pub(crate) fn engine_flag(name: &str, shell: Shell) -> String {
        format!("--engine={}", argument(name, shell))
    }
}

/// The command that opens `session` again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resume<'a> {
    /// The session open at the end.
    pub(crate) session: SessionId,
    /// The engine of the config file the chat moved to with `/model NAME` and ended on; `None` for a chat that never
    /// moved, whose line is as it always was.
    pub(crate) engine: Option<&'a str>,
    /// What placed the chat.
    pub(crate) placement: &'a Placement,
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
        engine: Option<&'a str>,
        placement: &'a Placement,
        shell: Shell,
    ) -> Self {
        let placing = if last == first {
            placed
        } else {
            Placing::OnlyHere
        };
        Self {
            session: last,
            engine,
            placement,
            placing,
            shell,
        }
    }
}

impl fmt::Display for Resume<'_> {
    /// The line: the session's id, then the command in backticks.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut chooses = format!("--session {}", self.session);
        if let Some(name) = self.engine {
            chooses.push(' ');
            chooses.push_str(&Placement::engine_flag(name, self.shell));
        }
        write!(
            f,
            "session {}: resume it with `{}`",
            self.session,
            self.placement.starts(&chooses, self.placing, self.shell)
        )
    }
}

#[cfg(test)]
mod tests;
