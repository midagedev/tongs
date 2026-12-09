//! The pure shell around the core: messages in, terminal bytes out.
//!
//! A runtime owns the terminal and the clock; this owns everything else. It applies messages, and when asked to
//! render it commits the lines that became final, draws the live region and returns the bytes that bring the terminal
//! to it. The bytes are the only thing that leaves, so a test can run a whole session and read what the terminal would
//! have received.

use crate::buffer::Buffer;
use crate::event::NodeId;
use crate::msg::{Effect, Msg};
use crate::present::Presenter;
use crate::state::{Config, State, commit, reduce};
use crate::view::view;

/// The UI: state, presenter and the buffer the view draws into.
#[derive(Debug)]
pub struct Ui {
    state: State,
    presenter: Presenter,
    buf: Buffer,
    size: (u16, u16),
}

impl Ui {
    /// A UI for a terminal that has shown nothing of ours yet.
    #[must_use]
    pub fn new(config: Config) -> Ui {
        let (cols, rows) = (config.cols.max(1), config.rows.max(1));
        Ui {
            state: State::new(config),
            presenter: Presenter::new(cols, rows),
            buf: Buffer::new(cols, rows),
            size: (cols, rows),
        }
    }

    /// Applies one message. A resize also tells the presenter, so the next frame redraws the live region.
    pub fn apply(&mut self, msg: Msg) -> Vec<Effect> {
        if let Msg::Resize { cols, rows } = &msg {
            let size = ((*cols).max(1), (*rows).max(1));
            if size != self.size {
                self.size = size;
                self.presenter.resize(size.0, size.1);
            }
        }
        reduce(&mut self.state, msg)
    }

    /// The bytes that bring the terminal to the current state; empty when it already shows it.
    pub fn render(&mut self) -> Vec<u8> {
        let lines = commit(&mut self.state);
        let frame = view(&self.state, &mut self.buf);
        self.presenter.present(&lines, &self.buf, frame)
    }

    /// The bytes that end the session: a last frame without the rows the live region held in reserve (see
    /// [`State::release`]), then the presenter's end (see [`Presenter::finish`]).
    pub fn finish(&mut self) -> Vec<u8> {
        self.state.release();
        let mut bytes = self.render();
        bytes.extend(self.presenter.finish());
        bytes
    }

    /// Milliseconds until the next tick is wanted (see [`State::tick_interval`]).
    #[must_use]
    pub fn tick_interval(&self) -> Option<u64> {
        self.state.tick_interval()
    }

    /// Whether an overlay or a waiting tool call holds the keys (see [`State::holds_keys`]): a host that routes keys
    /// to more than the UI sends them here first while this is true.
    #[must_use]
    pub fn holds_keys(&self) -> bool {
        self.state.holds_keys()
    }

    /// The node the tree overlay has selected, while it is open (see [`State::tree_selection`]).
    #[must_use]
    pub fn tree_selection(&self) -> Option<NodeId> {
        self.state.tree_selection()
    }

    /// The state, to read.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }
}
