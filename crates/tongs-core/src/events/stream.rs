//! The event stream: a bounded, lossy broadcast ring per session (tokio's `broadcast`). Sending never waits, so a
//! slow reader can never hold up the run or the journal; it loses its oldest events instead and is told how many.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::{self, Receiver, Sender};
use tokio_util::sync::CancellationToken;

use super::{Event, HookOutcome};
use crate::hooks::{HookEvent, Hooks, NotifyInput};

/// A session's events, as one reader reads them. Readers are independent: each sees every event sent while it
/// exists, unless it lags past the ring's capacity.
#[derive(Debug)]
pub struct EventStream {
    /// This reader's place in the ring.
    events: Receiver<Event>,
}

impl EventStream {
    /// The next event, waiting for one; [`Event::Lagged`] when this reader lost events since its last read; `None`
    /// once the session is gone and every event left has been read.
    ///
    /// # Cancel safety
    ///
    /// Dropped while it waits, no event is lost: the next call returns the event this one would have.
    pub async fn next(&mut self) -> Option<Event> {
        match self.events.recv().await {
            Ok(event) => Some(event),
            Err(RecvError::Lagged(dropped)) => Some(Event::Lagged { dropped }),
            Err(RecvError::Closed) => None,
        }
    }

    /// The next event if one is waiting, without waiting; [`Event::Lagged`] as [`EventStream::next`] gives it. `None`
    /// when none is waiting now or the session is gone.
    pub fn try_next(&mut self) -> Option<Event> {
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Lagged(dropped)) => Some(Event::Lagged { dropped }),
            Err(TryRecvError::Empty | TryRecvError::Closed) => None,
        }
    }
}

/// A session's sending side, and the first reader, made with the channel so it holds every event from the session's
/// start until a host asks for it.
#[derive(Debug)]
pub(crate) struct Channel {
    /// The sending side.
    events: Sender<Event>,
    /// The reader made with the channel, until the first [`Channel::subscribe`] takes it.
    first: Mutex<Option<Receiver<Event>>>,
    /// Cancelled when the session drops so any detached `notify` hook's process group is torn down cleanly.
    shutdown: CancellationToken,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Channel {
    /// A channel holding at most `capacity` events a reader has not read. The caller checks `capacity`
    /// ([`crate::run::Limits::events`]): `broadcast` refuses zero and sizes past half the address space.
    pub(crate) fn new(capacity: usize) -> Self {
        let (events, first) = broadcast::channel(capacity);
        Self {
            events,
            first: Mutex::new(Some(first)),
            shutdown: CancellationToken::new(),
        }
    }

    /// Sends `event` to every reader, never waiting.
    pub(crate) fn send(&self, event: Event) {
        // A send with no reader is the headless case (nobody subscribed, or every reader dropped): the event is for
        // readers only, and the journal holds the record. Not an error, so the result is matched and set aside.
        match self.events.send(event) {
            Ok(_) | Err(broadcast::error::SendError(_)) => {}
        }
    }

    /// Fires `notify` hooks detached from the caller's turn so slow or failing notifiers never delay approval or
    /// prompt flow; any failure (including timeout) is reported on this channel as [`Event::Hooked`].
    pub(crate) fn spawn_notify(&self, hooks: Arc<dyn Hooks>, input: NotifyInput) {
        if !hooks.has_hooks(HookEvent::Notify) {
            return;
        }
        let events = self.events.clone();
        let cancel = self.shutdown.child_token();
        tokio::spawn(async move {
            let report = hooks.notify(&input, &cancel).await;
            for record in report.failures {
                let event = Event::Hooked {
                    event: HookEvent::Notify,
                    hook: record.hook,
                    origin: record.origin,
                    tool: None,
                    entry: None,
                    outcome: HookOutcome::Failed {
                        error: record.failure.kind,
                        detail: record.failure.detail,
                    },
                };
                match events.send(event) {
                    Ok(_) | Err(broadcast::error::SendError(_)) => {}
                }
            }
        });
    }

    /// A reader: the first call gets every event since the session was made or opened (a repair at open among
    /// them), up to the capacity; every later call gets the events sent from its call on.
    pub(crate) fn subscribe(&self) -> EventStream {
        let first = self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        EventStream {
            events: first.unwrap_or_else(|| self.events.subscribe()),
        }
    }
}
