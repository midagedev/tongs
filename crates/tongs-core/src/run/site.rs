//! Where a run stands for the calls it makes: the model turn, and how many calls of each tool it answered, so that a tool
//! that writes a record of its call ([`crate::tools::CallSite`]) knows both.

use std::collections::BTreeMap;

use crate::ids::SessionId;
use crate::tools::CallSite;
use crate::units::UnixMillis;

/// The turn the run is in and the calls it has answered, by tool name.
#[derive(Default)]
pub(super) struct Made {
    turn: u32,
    ran: BTreeMap<String, u32>,
}

impl Made {
    /// The run is in `turn`, counted from 1.
    pub(super) fn begin(&mut self, turn: u32) {
        self.turn = turn;
    }

    /// Where a call of `tool` at `at` in `session` stands.
    pub(super) fn site(&self, session: SessionId, at: UnixMillis, tool: &str) -> CallSite {
        CallSite {
            session,
            turn: self.turn,
            at,
            earlier: self.ran.get(tool).copied().unwrap_or(0),
        }
    }

    /// A call of `tool` was answered.
    pub(super) fn answered(&mut self, tool: &str) {
        let count = self.ran.entry(tool.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
    }
}
