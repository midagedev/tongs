//! The state every connection shares: what is left of the script, the held sequence and the record.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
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
    /// How many replies the script held at the start.
    pub(crate) scripted: usize,
    /// The sequence the server holds.
    pub(crate) held: Held,
    /// Every request received, oldest first.
    pub(crate) requests: Vec<RecordedRequest>,
}

/// The settings, which never change, and the state, which does.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) config: Config,
    state: Mutex<State>,
}

impl Shared {
    pub(crate) fn new(config: Config, replies: VecDeque<Reply>) -> Self {
        let scripted = replies.len();
        Self {
            config,
            state: Mutex::new(State {
                replies,
                scripted,
                held: Held::default(),
                requests: Vec::new(),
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
}

impl Tap {
    pub(crate) fn new(shared: Arc<Shared>, index: usize, epoch: u64) -> Self {
        Self {
            shared,
            index,
            epoch,
        }
    }

    /// A frame of the body goes out: record it and take the answer as far as it says.
    pub(crate) fn sent(&self, bytes: &Bytes, progress: Progress) {
        let now = Instant::now();
        let mut state = self.shared.lock();
        if let Some(record) = state.requests.get_mut(self.index) {
            record.answer.extend_from_slice(bytes);
            record.answer_last_byte_at = Some(now);
        }
        state.held.advance(self.epoch, progress);
    }
}
