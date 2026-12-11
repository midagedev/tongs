//! The pure shell around the core: messages in, terminal bytes out.
//!
//! A runtime owns the terminal and the clock; this owns everything else. It applies messages, and when asked to
//! render it commits the lines that became final, draws the live region and returns the bytes that bring the terminal
//! to it. The bytes are the only thing that leaves, so a test can run a whole session and read what the terminal would
//! have received.

use crate::buffer::Buffer;
use crate::event::{Mono, NodeId};
use crate::msg::{Effect, Msg};
use crate::present::Presenter;
use crate::state::{Config, State, Ticked, commit, reduce_at};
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

    /// Applies one message, read at the UI's clock.
    pub fn apply(&mut self, msg: Msg) -> Vec<Effect> {
        let at = self.state.now;
        self.apply_at(msg, at)
    }

    /// Applies one message read at `at` ([`reduce_at`]). A resize also tells the presenter, so the next frame redraws
    /// the live region.
    pub fn apply_at(&mut self, msg: Msg, at: Mono) -> Vec<Effect> {
        if let Msg::Resize { cols, rows } = &msg {
            let size = ((*cols).max(1), (*rows).max(1));
            if size != self.size {
                self.size = size;
                self.presenter.resize(size.0, size.1);
            }
        }
        reduce_at(&mut self.state, msg, at)
    }

    /// The clock reads `at` (a [`Msg::Tick`]): says whether the screen may differ from the one drawn before, so a runtime
    /// draws a frame on [`Ticked::Changed`], the last frame of a movement too.
    #[must_use = "the fact says whether a frame is owed: `Pacer::clock` is the caller that draws it"]
    pub fn tick(&mut self, at: Mono) -> Ticked {
        self.state.tick(at)
    }

    /// The bytes that bring the terminal to the current state; empty when it already shows it.
    pub fn render(&mut self) -> Vec<u8> {
        let lines = commit(&mut self.state);
        let frame = view(&self.state, &mut self.buf);
        self.presenter.present(&lines, &self.buf, frame)
    }

    /// The bytes that end the session: a last frame with every movement at its end state and without the rows the live
    /// region held in reserve (see [`State::release`]), then the presenter's end (see [`Presenter::finish`]).
    pub fn finish(&mut self) -> Vec<u8> {
        self.state.end_motion();
        self.state.release();
        let mut bytes = self.render();
        bytes.extend(self.presenter.finish());
        bytes
    }

    /// The bytes that leave the terminal to another program for a while (see [`Presenter::suspend`]): the live region
    /// erased, nothing else changed. What the UI has not drawn yet (lines committed, a streaming tail) stays in the state
    /// and is drawn by the first frame after.
    pub fn suspend(&mut self) -> Vec<u8> {
        self.presenter.suspend()
    }

    /// The UI's clock: the latest instant it was told, never earlier than one it was told before.
    #[must_use]
    pub fn now(&self) -> Mono {
        self.state.now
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

    /// The lines the composer's history gained since the last call ([`State::take_remembered`]).
    #[must_use]
    pub fn take_remembered(&mut self) -> Vec<String> {
        self.state.take_remembered()
    }

    /// The state, to read.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::esc::Keys;
    use crate::event::{NodeId, Price, Stop, Tokens, TreeNode, TreeSnapshot, UiEvent};
    use crate::msg::{Key, KeyCode};
    use crate::status::{Motion, TICK_MS};
    use crate::style::{Depth, Theme};

    fn ui() -> Ui {
        Ui::new(Config {
            cols: 72,
            rows: 12,
            theme: Theme::Dark,
            depth: Depth::TrueColor,
            motion: Motion::Full,
            keys: Keys::Disambiguated,
        })
    }

    fn tree(active: u64) -> TreeSnapshot {
        let node = |id, parent: Option<u64>, label: &str, turn| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn,
            tokens: Some(Tokens(u64::from(turn) * 1_000)),
            price: Price::default(),
            prompt: None,
        };
        TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 0),
                node(2, Some(1), "one", 1),
                node(3, Some(2), "two", 2),
            ],
            active: NodeId(active),
        }
    }

    #[test]
    fn the_last_frame_of_a_session_draws_every_movement_at_its_end() {
        let mut ui = ui();
        // The conversation is at its tip, then moves back: the breadcrumb glows. A turn of 14 s ends: its words wait
        // out their ticks behind Gleed's eyes, shut.
        let tree_changed = |tree| Msg::Event(UiEvent::TreeChanged { tree });
        ui.apply(tree_changed(tree(3)));
        ui.apply(Msg::Key(Key::char('q')));
        ui.apply(Msg::Key(Key::plain(KeyCode::Enter)));
        assert_eq!(ui.tick(Mono(14_000)), Ticked::Changed, "the turn runs");
        ui.apply(Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }));
        ui.apply(tree_changed(tree(2)));
        assert_eq!(
            ui.tick(Mono(14_000 + TICK_MS)),
            Ticked::Changed,
            "one step into the cooling"
        );
        let shown = String::from_utf8_lossy(&ui.render()).into_owned();
        assert!(
            !shown.contains("done in"),
            "the frame before the last shows the turn done, not the words: {shown:?}"
        );
        assert!(
            ui.state().crumb_heat().is_some() && ui.state().tick_interval().is_some(),
            "and both movements are still under way"
        );
        let last = String::from_utf8_lossy(&ui.finish()).into_owned();
        assert!(
            last.contains("done in 14s"),
            "the last frame says how long the turn took: {last:?}"
        );
        assert_eq!(
            (ui.state().crumb_heat(), ui.state().tick_interval()),
            (None, None),
            "and the breadcrumb is at its ember and nothing is left to move"
        );
    }
}
