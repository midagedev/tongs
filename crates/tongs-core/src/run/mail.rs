//! The inbox in the run (design §7.8): the seat a host attached, and the two places a run reads it, a turn boundary and
//! the end of an answer that made no call.
//!
//! The journal is the only record of how far the inbox was read: a delivered message and a refused line each record the
//! position just past their line, and a boundary reads the position from the journal's last such record
//! ([`crate::inbox::position`]) and keeps no copy, so a run that was dropped between a write and its next step, a
//! reopened session and a rebuilt state all start from what the journal says.

use std::sync::Arc;

use super::error::{RunError, SessionError};
use super::session::{Seats, State};
use super::turn::Run;
use crate::entry::{Entry, EntryBody, InboxEntry, InboxEvent, NoteEntry};
use crate::events::{Event, Refusal};
use crate::inbox::{
    Attach, Fault, Inbox, InboxError, Ledger, Letter, Mail, Offset, Start, framed, position,
};
use crate::store::Durability;

/// A session's inbox: none, or the seat the host attached.
#[derive(Default)]
pub(crate) enum Wiring {
    /// No inbox is attached: a boundary reads nothing.
    #[default]
    Off,
    /// An inbox is attached.
    On(Arc<dyn Inbox>),
}

impl State {
    /// Attaches `seat`: the journal says which files this session read and how far, so the file it reads is left as it
    /// is, one it read before resumes where the journal left it, and one it never saw is recorded with the position
    /// reading begins at (`start`).
    pub(super) async fn attach_inbox(
        &mut self,
        seats: &Seats,
        seat: Arc<dyn Inbox>,
        start: Start,
    ) -> Result<(), SessionError> {
        match Ledger::of(self.journal.tree()).attach(seat.path()) {
            Attach::Current => {}
            Attach::Resumes(offset) => self.record_attached(seats, &seat, offset).await?,
            Attach::First => {
                let offset = match start {
                    Start::Beginning => Offset::START,
                    Start::End => seat.end().await?,
                };
                self.record_attached(seats, &seat, offset).await?;
            }
        }
        self.inbox = Wiring::On(seat);
        Ok(())
    }

    /// Writes the `attached` record of `seat`, reading from `offset`.
    async fn record_attached(
        &mut self,
        seats: &Seats,
        seat: &Arc<dyn Inbox>,
        offset: Offset,
    ) -> Result<(), SessionError> {
        let entry = Entry {
            id: seats.ids.entry(),
            parent: Some(self.journal.tree().active_entry()),
            at: seats.clock.now(),
            body: EntryBody::Inbox(InboxEntry {
                event: InboxEvent::Attached {
                    path: seat.path().clone(),
                    offset,
                },
            }),
        };
        self.journal.append(entry, Durability::Synced).await?;
        Ok(())
    }
}

impl Run<'_, '_> {
    /// Takes what is waiting in the inbox, if one is attached: at most [`crate::inbox::PER_TURN`] lines, each a `message`
    /// note on the path at the tip or a refusal off it, each recorded with the position past its line. `last` is the run's
    /// last entry; the answer is the new last entry and how many messages were delivered. Nothing is waited for: a line
    /// that has not arrived yet is read at the next boundary.
    ///
    /// # Errors
    ///
    /// [`RunError::Inbox`] when the file was cut or cannot be read; [`RunError::Journal`] when an entry cannot be written.
    ///
    /// # Cancel safety
    ///
    /// The read changes nothing. Each line taken is written whole before the next, and the position is the journal's, so a
    /// drop between two lines delivers the rest at the next boundary and none twice.
    pub(super) async fn receive(
        &mut self,
        last: Arc<Entry>,
    ) -> Result<(Arc<Entry>, usize), RunError> {
        let Wiring::On(seat) = &self.state.inbox else {
            return Ok((last, 0));
        };
        let seat = Arc::clone(seat);
        let Some(from) = position(self.state.journal.tree()) else {
            return Err(InboxError::NotAttached {
                path: seat.path().as_str().to_owned(),
            }
            .into());
        };
        let mut last = last;
        let mut messages = 0;
        for item in seat.fetch(from).await? {
            let end = item.end;
            match item.what {
                Ok(letter) => {
                    last = self.deliver(&letter, end).await?;
                    messages += 1;
                }
                Err(fault) => self.refuse_line(&fault, end, item.bytes).await?,
            }
        }
        Ok((last, messages))
    }

    /// The look at the inbox that an answer with no call gets before the run ends (design §7.8): `true` when a message was
    /// waiting and is written, so the run goes on with it; `last` moves to the last entry written. Nothing is waited for.
    ///
    /// # Errors
    ///
    /// As [`Run::receive`].
    pub(super) async fn goes_on(&mut self, last: &mut Arc<Entry>) -> Result<bool, RunError> {
        let (tip, delivered) = self.receive(Arc::clone(last)).await?;
        *last = tip;
        Ok(delivered > 0)
    }

    /// Writes `letter` as a `message` note and says so.
    async fn deliver(&mut self, letter: &Letter, end: Offset) -> Result<Arc<Entry>, RunError> {
        let mail = Mail {
            from: letter.from().clone(),
            offset: end,
        };
        let note = NoteEntry::message(framed(letter.from(), letter.text()), mail);
        let entry = self
            .append_path_as(EntryBody::Note(note), Durability::Written)
            .await?;
        self.ctx.events.send(Event::Received {
            entry: entry.id,
            from: letter.from().clone(),
            offset: end,
            text: Arc::from(letter.text()),
        });
        Ok(entry)
    }

    /// Records a line that was refused by name, past which the position moves, and says so.
    async fn refuse_line(
        &mut self,
        fault: &Fault,
        end: Offset,
        bytes: u64,
    ) -> Result<(), RunError> {
        self.append_side(EntryBody::Inbox(InboxEntry {
            event: InboxEvent::Refused {
                offset: end,
                bytes,
                cause: fault.cause(),
            },
        }))
        .await?;
        self.ctx.events.send(Event::InboxRefused {
            offset: end,
            bytes,
            refusal: Refusal::of(fault),
        });
        Ok(())
    }
}
