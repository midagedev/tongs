use super::{Busy, Session};
use crate::entry::{EngineEntry, EntryBody};
use crate::run::error::SwitchError;
use crate::run::tools::SessionTools;
use crate::run::turn::{Ctx, Run};
use crate::wire::RequestFields;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    Switched,
    Already,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unrecorded {
    AsStarted,
    Record,
}

impl Session {
    pub async fn use_engine(
        &self,
        on: &EngineEntry,
        unrecorded: Unrecorded,
    ) -> Result<Moved, SwitchError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SwitchError::Busy { session })?;
        let seats = self.inner.seats.as_ref();
        self.settle_interrupted(&mut state).await?;
        let held = seats
            .engine(&on.engine)
            .ok_or_else(|| SwitchError::UnknownEngine {
                engine: on.engine.clone(),
            })?;
        let says_so = match state.journal.tree().engine_entry() {
            Some(last) => last == on,
            None => unrecorded == Unrecorded::AsStarted,
        };
        if state.engine.id() == &on.engine && says_so {
            return Ok(Moved::Already);
        }
        let facts = seats.facts_of(&on.engine).await?;
        let path_slots = state
            .journal
            .tree()
            .path_slot_indices(state.journal.tree().active_entry())
            .unwrap_or_default();
        let policy_slots = state.journal.tree().flagged_slots_for_path(
            &path_slots,
            crate::tree::FLAG_POLICY_ALWAYS,
            true,
        );
        let reloaded_policies = crate::journal::reload_slots(
            state.journal.store().as_ref(),
            session,
            state.journal.tree(),
            &policy_slots,
        )
        .await?;
        let policies: Vec<_> = state
            .journal
            .tree()
            .resolve_slots(&policy_slots, &reloaded_policies)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect();
        if !says_so {
            let ctx = Ctx {
                seats,
                events: &self.inner.events,
            };
            Run::new(&mut state, &ctx)
                .append_side(EntryBody::Engine(on.clone()))
                .await?;
        }
        let fields = RequestFields {
            model: on.engine.served_model.clone(),
            ..state.fields.clone()
        };
        let sight = seats.sight_of(held.as_ref());
        state.tools = SessionTools::opened_with_policies(
            seats.tools.as_ref(),
            state.journal.tree(),
            &policies,
            state.tools.work().clone(),
            sight,
        );
        state.sight = sight;
        state.engine = held;
        state.facts = facts;
        state.fields = fields;
        Ok(Moved::Switched)
    }
}
