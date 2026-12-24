use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use bytes::Bytes;

use crate::config::Config;
use crate::held::{Held, Progress};
use crate::record::RecordedRequest;
use crate::script::Reply;

#[derive(Debug)]
pub(crate) struct State {
    pub(crate) replies: VecDeque<Reply>,
    pub(crate) script_len: usize,
    pub(crate) held: Held,
    pub(crate) requests: Vec<RecordedRequest>,
    pub(crate) departures: Vec<Departure>,
}

impl State {
    pub(crate) fn next_reply(&mut self, looped: bool) -> Option<Reply> {
        let reply = self.replies.pop_front()?;
        if looped {
            self.replies.push_back(reply.clone());
        }
        Some(reply)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Departure(Arc<OnceLock<Instant>>);

impl Departure {
    fn happened(&self) {
        self.0.get_or_init(Instant::now);
    }

    pub(crate) fn at(&self) -> Option<Instant> {
        self.0.get().copied()
    }
}

#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    state: Mutex<State>,
}

impl Shared {
    pub(crate) fn new(config: Config, replies: VecDeque<Reply>) -> Self {
        let script_len = replies.len();
        Self {
            config,
            state: Mutex::new(State {
                replies,
                script_len,
                held: Held::default(),
                requests: Vec::new(),
                departures: Vec::new(),
            }),
        }
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Debug)]
pub(crate) struct Tap {
    shared: Arc<Shared>,
    index: usize,
    epoch: u64,
    departure: Departure,
}

impl Tap {
    pub(crate) fn new(shared: Arc<Shared>, index: usize, epoch: u64, departure: Departure) -> Self {
        Self {
            shared,
            index,
            epoch,
            departure,
        }
    }

    pub(crate) fn sent(&self, bytes: &Bytes, progress: Progress) {
        let now = Instant::now();
        let mut state = self.shared.lock();
        if let Some(record) = state.requests.get_mut(self.index) {
            if self.shared.config.keeps_texts {
                record.answer.extend_from_slice(bytes);
            }
            record.answer_last_byte_at = Some(now);
            if progress == Progress::Delta {
                record.deltas_sent += 1;
            }
        }
        state.held.advance(self.epoch, progress);
    }

    pub(crate) fn left(&self) {
        self.departure.happened();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::config::Profile;

    #[test]
    fn a_departure_stamped_under_the_state_lock_does_not_wait_for_it() {
        let shared = Arc::new(Shared::new(Config::of(Profile::Plain), VecDeque::new()));
        let departure = Departure::default();
        let tap = Tap::new(Arc::clone(&shared), 0, 0, departure.clone());
        let (done, finished) = mpsc::channel();
        let holder = Arc::clone(&shared);
        thread::spawn(move || {
            let _held = holder.lock();
            tap.left();
            done.send(()).ok();
        });
        assert!(
            finished.recv_timeout(Duration::from_secs(5)).is_ok(),
            "Tap::left returned while the state lock was held on its own thread"
        );
        assert!(
            departure.at().is_some(),
            "the departure was stamped and a reader sees it without the lock"
        );
    }
}
