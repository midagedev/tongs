use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::{self, Receiver, Sender};
use tokio_util::sync::CancellationToken;

use super::{Event, HookOutcome};
use crate::hooks::{HookEvent, Hooks, NotifyInput};

#[derive(Debug)]
pub struct EventStream {
    events: Receiver<Event>,
}

impl EventStream {
    pub async fn next(&mut self) -> Option<Event> {
        match self.events.recv().await {
            Ok(event) => Some(event),
            Err(RecvError::Lagged(dropped)) => Some(Event::Lagged { dropped }),
            Err(RecvError::Closed) => None,
        }
    }

    pub fn try_next(&mut self) -> Option<Event> {
        match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Lagged(dropped)) => Some(Event::Lagged { dropped }),
            Err(TryRecvError::Empty | TryRecvError::Closed) => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Channel {
    events: Sender<Event>,
    first: Mutex<Option<Receiver<Event>>>,
    shutdown: CancellationToken,
}

impl Drop for Channel {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl Channel {
    pub(crate) fn new(capacity: usize) -> Self {
        let (events, first) = broadcast::channel(capacity);
        Self {
            events,
            first: Mutex::new(Some(first)),
            shutdown: CancellationToken::new(),
        }
    }

    pub(crate) fn send(&self, event: Event) {
        match self.events.send(event) {
            Ok(_) | Err(broadcast::error::SendError(_)) => {}
        }
    }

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
