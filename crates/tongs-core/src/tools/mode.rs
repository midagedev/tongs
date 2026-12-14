use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::plan::Effect;
use crate::tree::Tree;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    #[default]
    Ask,
    Edits,
    Plan,
    All,
}

impl ApprovalMode {
    pub const WORDS: [&'static str; 4] = ["ask", "edits", "plan", "all"];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Plan => "plan",
            Self::All => "all",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        [Self::Ask, Self::Edits, Self::Plan, Self::All]
            .into_iter()
            .find(|mode| mode.word() == word)
    }

    #[must_use]
    pub const fn cycled(self) -> Self {
        match self {
            Self::Ask => Self::Edits,
            Self::Edits => Self::Plan,
            Self::Plan | Self::All => Self::Ask,
        }
    }

    #[must_use]
    pub const fn asks(self, effect: &Effect) -> bool {
        match self {
            Self::Ask | Self::Plan => true,
            Self::All => false,
            Self::Edits => match effect {
                Effect::Write(_)
                | Effect::Move { .. }
                | Effect::Memory { .. }
                | Effect::Skill { .. } => false,
                Effect::Read(_)
                | Effect::Network { .. }
                | Effect::Process { .. }
                | Effect::Browser { .. }
                | Effect::Host { .. }
                | Effect::Mcp { .. } => true,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AllPermit {
    #[default]
    Withheld,
    Granted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ModeError {
    #[error(
        "mode_all_withheld: the host did not permit mode all — it permits it when it starts the session"
    )]
    AllWithheld,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopened {
    Kept(ApprovalMode),
    Downgraded { from: ApprovalMode },
}

#[derive(Debug)]
pub struct ModeSeat {
    permit: AllPermit,
    now: Mutex<ApprovalMode>,
}

impl ModeSeat {
    #[must_use]
    pub const fn new(permit: AllPermit) -> Self {
        Self {
            permit,
            now: Mutex::new(ApprovalMode::Ask),
        }
    }

    #[must_use]
    pub const fn permit(&self) -> AllPermit {
        self.permit
    }

    #[must_use]
    pub fn get(&self) -> ApprovalMode {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, mode: ApprovalMode) -> Result<(), ModeError> {
        if mode == ApprovalMode::All && self.permit == AllPermit::Withheld {
            return Err(ModeError::AllWithheld);
        }
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = mode;
        Ok(())
    }

    pub fn cycle(&self) -> ApprovalMode {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        *now = now.cycled();
        *now
    }

    pub fn reopen(&self, recorded: ApprovalMode) -> Reopened {
        match self.set(recorded) {
            Ok(()) => Reopened::Kept(recorded),
            Err(ModeError::AllWithheld) => {
                *self.now.lock().unwrap_or_else(PoisonError::into_inner) = ApprovalMode::Ask;
                Reopened::Downgraded { from: recorded }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recorded {
    #[default]
    Never,
    Was(ApprovalMode),
}

impl Recorded {
    #[must_use]
    pub fn mode(self) -> ApprovalMode {
        match self {
            Self::Never => ApprovalMode::default(),
            Self::Was(mode) => mode,
        }
    }
}

#[must_use]
pub fn recorded_mode(tree: &Tree) -> Recorded {
    tree.recorded_mode()
}

#[cfg(test)]
mod tests;
