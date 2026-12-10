//! Frame pacing as a pure function of the times it is told: when the runtime must wake, and whether a frame or a tick
//! is due. The runtime reads the clock; this decides.
//!
//! Input is never held for a frame: the runtime reads keys on their own thread and applies every message that has
//! arrived before it draws, so a burst of deltas or keystrokes costs one frame, and a slow terminal delays the picture
//! and not the keys.

use crate::event::Mono;
use crate::state::Ticked;
use crate::ui::Ui;

/// Frame and tick bookkeeping.
#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    frame_ms: u64,
    last_frame: Option<Mono>,
    last_tick: Option<Mono>,
    dirty: bool,
}

impl Pacer {
    /// A pacer that draws at most one frame every `frame_ms` milliseconds.
    #[must_use]
    pub const fn new(frame_ms: u64) -> Pacer {
        Pacer {
            frame_ms,
            last_frame: None,
            last_tick: None,
            dirty: false,
        }
    }

    /// Something changed: a frame is wanted.
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Whether a frame is wanted and the frame cap allows it at `now`.
    #[must_use]
    pub fn frame_due(&self, now: Mono) -> bool {
        self.dirty
            && self
                .last_frame
                .is_none_or(|last| now.since(last) >= self.frame_ms)
    }

    /// A frame was drawn at `now`.
    pub fn presented(&mut self, now: Mono) {
        self.dirty = false;
        self.last_frame = Some(now);
    }

    /// Whether the next tick is due at `now`, given the interval the UI asked for.
    #[must_use]
    pub fn tick_due(&self, now: Mono, interval: Option<u64>) -> bool {
        interval.is_some_and(|every| self.last_tick.is_none_or(|last| now.since(last) >= every))
    }

    /// A tick was sent at `now`.
    pub fn ticked(&mut self, now: Mono) {
        self.last_tick = Some(now);
    }

    /// Tells `ui` it is `now`. A frame is wanted when the tick changed what the view shows ([`Ticked::Changed`]), and
    /// the tick that ends a movement is one: after it the UI asks for no clock, and its last frame is drawn here or
    /// nowhere. A tick counts as sent when one was due by the interval the UI had asked for until now.
    pub fn clock(&mut self, ui: &mut Ui, now: Mono) {
        let due = self.tick_due(now, ui.tick_interval());
        if ui.tick(now) == Ticked::Changed {
            self.mark_dirty();
        }
        if due {
            self.ticked(now);
        }
    }

    /// How long the runtime may wait for input before something is due; `None` waits for input alone.
    #[must_use]
    pub fn wait(&self, now: Mono, interval: Option<u64>) -> Option<u64> {
        let frame = self.dirty.then(|| {
            self.last_frame
                .map_or(0, |last| (last.0 + self.frame_ms).saturating_sub(now.0))
        });
        let tick = interval.map(|every| {
            self.last_tick
                .map_or(0, |last| (last.0 + every).saturating_sub(now.0))
        });
        match (frame, tick) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;
    use crate::esc::Keys;
    use crate::event::{Held, NodeId, Price, Stop, Tokens, TreeNode, TreeSnapshot, UiEvent};
    use crate::msg::{Key, KeyCode, Msg};
    use crate::state::Config;
    use crate::status::Motion;
    use crate::style::{Depth, Theme};
    use crate::view::view;

    #[test]
    fn a_frame_waits_for_the_cap_and_for_a_change() {
        let mut pacer = Pacer::new(16);
        assert!(
            !pacer.frame_due(Mono(0)),
            "nothing changed, nothing to draw"
        );
        pacer.mark_dirty();
        assert!(pacer.frame_due(Mono(0)), "the first frame is due at once");
        pacer.presented(Mono(100));
        pacer.mark_dirty();
        assert!(
            !pacer.frame_due(Mono(110)),
            "a second change inside the cap waits"
        );
        assert_eq!(
            pacer.wait(Mono(110), None),
            Some(6),
            "and the runtime wakes when the cap ends"
        );
        assert!(
            pacer.frame_due(Mono(116)),
            "the cap ends 16 ms after the last frame"
        );
    }

    #[test]
    fn ticks_follow_the_interval_the_ui_asked_for() {
        let mut pacer = Pacer::new(16);
        assert!(!pacer.tick_due(Mono(0), None), "no interval, no tick");
        assert!(
            pacer.tick_due(Mono(0), Some(80)),
            "the first tick is due at once"
        );
        pacer.ticked(Mono(0));
        assert!(
            !pacer.tick_due(Mono(79), Some(80)),
            "not before the interval"
        );
        assert_eq!(
            pacer.wait(Mono(30), Some(80)),
            Some(50),
            "the runtime sleeps until the next tick"
        );
        assert!(pacer.tick_due(Mono(80), Some(80)), "due at the interval");
        assert_eq!(
            pacer.wait(Mono(0), None),
            None,
            "with nothing due the runtime waits for input alone"
        );
    }

    /// A runtime's glue over a `Ui`: the clock, a frame when one is due, and how long it may sleep.
    struct Glue {
        ui: Ui,
        pacer: Pacer,
        now: u64,
    }

    impl Glue {
        fn new() -> Glue {
            Glue {
                ui: Ui::new(Config {
                    cols: 72,
                    rows: 12,
                    theme: Theme::Dark,
                    depth: Depth::TrueColor,
                    motion: Motion::Full,
                    keys: Keys::Disambiguated,
                }),
                pacer: Pacer::new(16),
                now: 0,
            }
        }

        /// A message read at `now`: the clock moves first, then it is applied, and a frame is wanted.
        fn send(&mut self, msg: Msg) {
            self.pacer.clock(&mut self.ui, Mono(self.now));
            drop(self.ui.apply(msg));
            self.pacer.mark_dirty();
        }

        fn event(&mut self, event: UiEvent) {
            self.send(Msg::Event(event));
        }

        /// One pass of the loop: the clock, then a frame when one is due.
        fn pass(&mut self) {
            let now = Mono(self.now);
            self.pacer.clock(&mut self.ui, now);
            if self.pacer.frame_due(now) {
                drop(self.ui.render());
                self.pacer.presented(now);
            }
        }

        /// Passes until the loop would block on input alone.
        fn quiet(&mut self) {
            for _ in 0..400 {
                self.pass();
                let Some(ms) = self.pacer.wait(Mono(self.now), self.ui.tick_interval()) else {
                    return;
                };
                self.now += ms.max(1);
            }
            panic!("the clock never goes quiet");
        }

        /// Whether the terminal shows what the UI is: a render now has nothing to write.
        fn shows_the_ui(&mut self) -> bool {
            self.ui.render().is_empty()
        }

        /// The status rule as the UI would draw it now.
        fn rule(&self) -> String {
            let mut buf = Buffer::new(1, 1);
            let frame = view(self.ui.state(), &mut buf);
            (0..frame.rows)
                .rev()
                .map(|y| buf.row_text(y))
                .find(|row| row.contains("───"))
                .unwrap_or_default()
        }

        /// A new session opened, then a turn of 3 s that ends well after `before_end` happened to the UI.
        fn turn_of_3s(&mut self, usage: bool, before_end: impl FnOnce(&mut Glue)) {
            self.event(UiEvent::Opened {
                model: "m".to_owned(),
                engine: "e".to_owned(),
                folder: "~/w".to_owned(),
                held: Held::Empty,
            });
            self.quiet();
            self.now += 2_000;
            self.send(Msg::Key(Key::char('q')));
            self.send(Msg::Key(Key::plain(KeyCode::Enter)));
            self.now += 3_000;
            before_end(self);
            if usage {
                self.event(UiEvent::Usage {
                    reused: Some(Tokens(100)),
                    reread: Some(Tokens(20)),
                    verdict: None,
                });
            }
            self.event(UiEvent::TurnEnded { stop: Stop::Done });
            self.quiet();
        }
    }

    #[test]
    fn the_tick_that_ends_the_cooling_ember_draws_the_words_it_leaves() {
        for (what, usage, focused) in [
            ("no counts", false, true),
            (
                "no counts, the window unfocused (ticks a second apart)",
                false,
                false,
            ),
            ("with counts", true, true),
        ] {
            let mut glue = Glue::new();
            glue.turn_of_3s(usage, |glue| {
                glue.send(Msg::Focus { focused });
            });
            assert!(
                glue.rule().starts_with("done in 3s "),
                "{what}: the rule the loop is left blocked on says how long the turn took, not a step of the ember: {:?}",
                glue.rule()
            );
            assert!(
                glue.shows_the_ui(),
                "{what}: and the terminal was written that last frame"
            );
        }
    }

    #[test]
    fn the_tick_that_ends_a_breadcrumb_glow_draws_its_last_frame() {
        let node = |id, parent: Option<u64>, label: &str, turn| TreeNode {
            id: NodeId(id),
            parent: parent.map(NodeId),
            label: label.to_owned(),
            turn,
            tokens: Some(Tokens(u64::from(turn) * 1_000)),
            price: Price::default(),
            prompt: None,
        };
        let tree = |active| TreeSnapshot {
            nodes: vec![
                node(1, None, "start", 0),
                node(2, Some(1), "one", 1),
                node(3, Some(2), "two", 2),
            ],
            active: NodeId(active),
        };
        let mut glue = Glue::new();
        glue.event(UiEvent::TreeChanged { tree: tree(3) });
        glue.quiet();
        // A switch to an earlier node: the breadcrumb glows for the move, and its clock runs down to the ember.
        glue.now += 1_000;
        glue.event(UiEvent::TreeChanged { tree: tree(2) });
        glue.quiet();
        assert!(
            glue.shows_the_ui(),
            "the glow's last step was drawn when the clock went quiet"
        );
    }

    #[test]
    fn a_tick_with_nothing_moving_wants_no_frame() {
        let mut glue = Glue::new();
        glue.quiet();
        glue.now += 10_000;
        glue.pacer.clock(&mut glue.ui, Mono(glue.now));
        assert_eq!(
            glue.ui.tick_interval(),
            None,
            "an idle UI asks for no clock"
        );
        assert!(
            !glue.pacer.frame_due(Mono(glue.now + 1_000)),
            "and a clock reading of it draws nothing"
        );
    }
}
