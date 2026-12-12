//! The state every connection shares: what is left of the script, the held sequence and the record.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Instant;

use bytes::Bytes;

use crate::config::Config;
use crate::held::{Held, Progress};
use crate::record::RecordedRequest;
use crate::script::Reply;

/// What the connections change, behind one lock.
#[derive(Debug)]
pub(crate) struct State {
    /// The replies not used yet.
    pub(crate) replies: VecDeque<Reply>,
    /// How many replies the script held at the start: what the message of an exhausted script says.
    pub(crate) script_len: usize,
    /// The sequence the server holds.
    pub(crate) held: Held,
    /// Every request received, oldest first.
    pub(crate) requests: Vec<RecordedRequest>,
    /// When each request's client left, in the order of `requests`: apart from the record so that a body dropped while
    /// the state is locked (a panic unwinding through the lock's holder) never waits for the lock it is under.
    pub(crate) departures: Vec<Departure>,
}

/// The moment a client left a response unfinished, set at most once and without a lock.
#[derive(Debug, Clone, Default)]
pub(crate) struct Departure(Arc<OnceLock<Instant>>);

impl Departure {
    /// Stamps the departure now, unless one is already stamped.
    fn happened(&self) {
        self.0.get_or_init(Instant::now);
    }

    /// When the client left, if it has.
    pub(crate) fn at(&self) -> Option<Instant> {
        self.0.get().copied()
    }
}

/// The settings, which never change, and the state, which does.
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

    /// Locks the state; a poisoned lock still holds a consistent record (nothing panics while it is held).
    pub(crate) fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a response's body does to the fake's state as hyper takes its frames: records the bytes and the instant, and
/// grows the held answer. It is how a stream the client leaves mid-way leaves exactly the frames that were sent.
#[derive(Debug)]
pub(crate) struct Tap {
    shared: Arc<Shared>,
    /// The position of this request's record, which is pushed under the lock that built the response.
    index: usize,
    /// The held sequence this response belongs to.
    epoch: u64,
    /// Set when the connection drops the response's body before it ended.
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

    /// A frame of the body goes out: record it and take the answer as far as it says.
    pub(crate) fn sent(&self, bytes: &Bytes, progress: Progress) {
        let now = Instant::now();
        let mut state = self.shared.lock();
        if let Some(record) = state.requests.get_mut(self.index) {
            record.answer.extend_from_slice(bytes);
            record.answer_last_byte_at = Some(now);
            if progress == Progress::Delta {
                record.deltas_sent += 1;
            }
        }
        state.held.advance(self.epoch, progress);
    }

    /// The connection dropped this response's body before it ended. It takes no lock: a body is dropped wherever its
    /// response is, including under the state's lock.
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

    /// A response's body is dropped wherever its response is, and that can be under the state's lock (a panic unwinding
    /// out of the code that holds it). Stamping the departure there must not wait for the lock it is under: it would
    /// wait for itself. The stamp runs on a thread that holds the lock, and a deadlock shows as the timeout.
    #[test]
    fn a_departure_stamped_under_the_state_lock_does_not_wait_for_it() {
        let shared = Arc::new(Shared::new(Config::of(Profile::Plain), VecDeque::new()));
        let departure = Departure::default();
        let tap = Tap::new(Arc::clone(&shared), 0, 0, departure.clone());
        let (done, finished) = mpsc::channel();
        let holder = Arc::clone(&shared);
        // The thread is left behind if it deadlocks: the test is over by then and the process ends.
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
