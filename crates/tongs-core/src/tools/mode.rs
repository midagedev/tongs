//! The approval mode: how much a session's calls may do without asking the person (design §7.3).
//!
//! One enum of four modes, and the seat that holds the one in force. A mode answers one question per effect: does it
//! ask? The order that decides a call is written once, in [`super::ApprovalGate::judge_under`]: a deny rule, then plan
//! mode, then an allow rule, then the mode, then the person.
//!
//! `all` is the one mode a host must permit when it starts the chat ([`AllPermit`]): the seat refuses it otherwise, so
//! no key, command or journal can put a session in it.

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::plan::Effect;
use crate::entry::{EntryBody, PolicyEvent};
use crate::tree::Tree;

/// How much a call may do without asking. The words are the ones a person types (`/mode edits`) and the journal keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Every effect asks but a read inside a granted root (design §7.3). The default.
    #[default]
    Ask,
    /// A file write or move, inside the work folder, and a note saved or forgotten run without asking; a command, an MCP
    /// call and the rest ask.
    Edits,
    /// Nothing that changes anything runs: such a call is answered to the model with a named refusal and the person is
    /// not asked. A read runs as it does under `ask`.
    Plan,
    /// Nothing asks. Only a host that permitted it ([`AllPermit`]) can put a session here.
    All,
}

impl ApprovalMode {
    /// The words of the modes, in the order the cycle and the help list them.
    pub const WORDS: [&'static str; 4] = ["ask", "edits", "plan", "all"];

    /// The word of this mode.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Plan => "plan",
            Self::All => "all",
        }
    }

    /// The mode `word` names, when it names one: lower case, exactly as [`ApprovalMode::word`] writes it.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        [Self::Ask, Self::Edits, Self::Plan, Self::All]
            .into_iter()
            .find(|mode| mode.word() == word)
    }

    /// The mode a key press cycles to: `ask`, `edits`, `plan`, `ask`. `all` is never a step of the cycle, and leaving
    /// it by the cycle goes to `ask`.
    #[must_use]
    pub const fn cycled(self) -> Self {
        match self {
            Self::Ask => Self::Edits,
            Self::Edits => Self::Plan,
            Self::Plan | Self::All => Self::Ask,
        }
    }

    /// Whether `effect` asks under this mode, beyond what the policy and the rules already settled: `ask` and `plan`
    /// leave every effect asking (plan refuses the effects beyond reading before this is read), `edits` lets a write
    /// or a move through, `all` lets everything through.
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

/// Whether the host permitted mode `all` when it started the chat. The one gate: a seat built with `Withheld` refuses
/// `all` however it is asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AllPermit {
    /// `all` cannot be chosen.
    #[default]
    Withheld,
    /// `all` can be chosen by name (never by the cycle).
    Granted,
}

/// Why a mode was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum ModeError {
    /// `all` was asked for and the host did not permit it.
    #[error(
        "mode_all_withheld: the host did not permit mode all — it permits it when it starts the session"
    )]
    AllWithheld,
}

/// What a saved mode became in a chat that opened its session again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopened {
    /// The session is in the mode it was left in.
    Kept(ApprovalMode),
    /// The session was left in `all`, which this host did not permit: it is in `ask`.
    Downgraded {
        /// What it was left in.
        from: ApprovalMode,
    },
}

/// The mode in force, shared by the chat's sessions and the gates of their toolboxes: a gate reads it when it judges a
/// call, so a switch applies from the next call and a card already open stays a question. The lock is held for one
/// read or one write, never across an `.await`.
#[derive(Debug)]
pub struct ModeSeat {
    permit: AllPermit,
    now: Mutex<ApprovalMode>,
}

impl ModeSeat {
    /// A seat in `ask`, where `permit` says whether `all` can be chosen.
    #[must_use]
    pub const fn new(permit: AllPermit) -> Self {
        Self {
            permit,
            now: Mutex::new(ApprovalMode::Ask),
        }
    }

    /// Whether `all` can be chosen.
    #[must_use]
    pub const fn permit(&self) -> AllPermit {
        self.permit
    }

    /// The mode in force.
    #[must_use]
    pub fn get(&self) -> ApprovalMode {
        *self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts the seat in `mode`.
    ///
    /// # Errors
    ///
    /// [`ModeError::AllWithheld`] for `all` when the host did not permit it; the seat is unchanged.
    pub fn set(&self, mode: ApprovalMode) -> Result<(), ModeError> {
        if mode == ApprovalMode::All && self.permit == AllPermit::Withheld {
            return Err(ModeError::AllWithheld);
        }
        *self.now.lock().unwrap_or_else(PoisonError::into_inner) = mode;
        Ok(())
    }

    /// Moves the seat one step of the cycle ([`ApprovalMode::cycled`]) and returns the mode it is in now.
    pub fn cycle(&self) -> ApprovalMode {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        *now = now.cycled();
        *now
    }

    /// Puts the seat in the mode a reopened session was left in, `recorded`: the same mode, except `all` on a host that
    /// did not permit it, which becomes `ask` and says so.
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

/// What a session's journal records of the mode it was left in: nothing (a session that never switched), or the mode of
/// its last record. A journal with no record and one that records `ask` are told apart here so a reopened session that
/// never chose a mode says nothing, while one left in `ask` after another mode is not mistaken for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Recorded {
    /// No `policy` entry of a mode switch: the session runs in `ask`, as a new one does.
    #[default]
    Never,
    /// The last record says the session was left in this mode.
    Was(ApprovalMode),
}

impl Recorded {
    /// The mode a session with this record is in until a switch says another: the recorded one, else `ask`.
    #[must_use]
    pub fn mode(self) -> ApprovalMode {
        match self {
            Self::Never => ApprovalMode::default(),
            Self::Was(mode) => mode,
        }
    }
}

/// What a journal's tree records of the mode its session was left in: its last `policy` entry of a mode switch,
/// whatever branch it hangs off (the mode belongs to the session, not to a branch). A scan of the tree: a session keeps
/// its answer in its state and reads the tree again only when it rebuilds from it.
#[must_use]
pub fn recorded_mode(tree: &Tree) -> Recorded {
    tree.entries()
        .iter()
        .rev()
        .find_map(|entry| match &entry.body {
            EntryBody::Policy(policy) => match &policy.event {
                PolicyEvent::Mode { mode } => Some(Recorded::Was(*mode)),
                PolicyEvent::Start { .. }
                | PolicyEvent::Always { .. }
                | PolicyEvent::GrantDir { .. } => None,
            },
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Command(_)
            | EntryBody::Note(_)
            | EntryBody::Cut(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_) => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
