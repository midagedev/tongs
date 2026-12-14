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

#[derive(Default)]
pub(crate) enum Wiring {
    #[default]
    Off,
    On(Arc<dyn Inbox>),
}

impl State {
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

    pub(super) async fn goes_on(&mut self, last: &mut Arc<Entry>) -> Result<bool, RunError> {
        let (tip, delivered) = self.receive(Arc::clone(last)).await?;
        *last = tip;
        Ok(delivered > 0)
    }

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
