use std::fmt;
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

    pub(crate) fn engine_flag(name: &str, shell: Shell) -> String {
        format!("--engine={}", argument(name, shell))
    }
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
