use std::collections::BTreeMap;

use crate::ids::SessionId;
use crate::tools::CallSite;
use crate::units::UnixMillis;

#[derive(Default)]
pub(super) struct Made {
    turn: u32,
    ran: BTreeMap<String, u32>,
}

impl Made {
    pub(super) fn begin(&mut self, turn: u32) {
        self.turn = turn;
    }

    pub(super) fn site(&self, session: SessionId, at: UnixMillis, tool: &str) -> CallSite {
        CallSite {
            session,
            turn: self.turn,
            at,
            earlier: self.ran.get(tool).copied().unwrap_or(0),
        }
    }

    pub(super) fn answered(&mut self, tool: &str) {
        let count = self.ran.entry(tool.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
    }
}
