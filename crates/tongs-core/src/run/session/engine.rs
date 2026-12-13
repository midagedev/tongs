//! Moving a session onto another engine the harness holds: the `engine` entry that records it, and the state that
//! follows it.

use super::{Busy, Session};
use crate::entry::{EngineEntry, EntryBody};
use crate::run::error::SwitchError;
use crate::run::tools::SessionTools;
use crate::run::turn::{Ctx, Run};
use crate::wire::RequestFields;

/// What [`Session::use_engine`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// The session runs on the engine from now on, and the journal says so (an `engine` entry was written when it did
    /// not already).
    Switched,
    /// The session already ran on it, and the journal already said so; nothing was written.
    Already,
}

/// What a session whose journal holds no `engine` entry says about its engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unrecorded {
    /// That it runs on the engine its host started on: no entry is written for it, so a host that never moved leaves the
    /// sessions it opens as they are (nothing is added to a journal that was not asked about, and an older tongs reads it).
    AsStarted,
    /// Nothing: an entry is written, so the journal alone says which engine the session runs on.
    Record,
}

impl Session {
    /// Puts the session on the engine `on` names, which the harness holds ([`crate::run::Harness::adopt`]): from the next
    /// request on, the requests go to it with its served model, under its facts, and the sampling fields the session
    /// already had. The journal is made to say so: an `engine` side entry, written synced, when its last `engine` entry
    /// is not `on` (a session with none is taken as `unrecorded` says), so a reopened session continues there. The
    /// history is not touched: the messages the engines before it made are sent as the plain messages they are, in the
    /// wire profile the session's header holds, which no engine switch changes (reasoning text is sent or left out by
    /// that profile's rule, whichever engine wrote it).
    ///
    /// The call is idempotent: a session that is on the engine and whose journal says so writes nothing and answers
    /// [`Moved::Already`]. A host calls it for a move (`/model NAME`) and before the requests it sends, so that the
    /// journal never says an engine the session did not last run on.
    ///
    /// # Errors
    ///
    /// [`SwitchError::Busy`] while a run or a command is on; [`SwitchError::UnknownEngine`] for an engine the harness
    /// does not hold; [`SwitchError::Journal`] when the entry cannot be written or the engine's facts cannot be read
    /// (the session is unchanged).
    ///
    /// # Cancel safety
    ///
    /// Dropped before the entry is written, nothing changed; dropped while it is written, the line lands whole, torn or
    /// not at all, and the session's next call repairs the journal as after a dropped run. A host that is dropped there
    /// and calls again finds the journal as it was or as written, and makes it say what it means.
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
        // Whether the engine takes images belongs to the engine: the new one's sight is decided as a start or an open
        // decides it, and the toolbox is made again with it, so a tool that returns an image answers for the engine
        // the next request goes to. The grants are the journal's, read back as a repair reads them.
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
