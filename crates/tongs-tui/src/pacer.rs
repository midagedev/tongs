//! Frame pacing and the order a loop does things in, as a pure function of the times it is told: when the runtime must
//! wake, what a pass applies and in what order, and whether a frame is due. The runtime reads the clock and the
//! terminal; this decides everything else, so a loop holds no ordering decision of its own.
//!
//! Input is never held for a frame: the runtime reads keys on their own thread, stamps each with the instant it read
//! it, and applies every message that has arrived before it draws ([`Pacer::input`]), so a burst of deltas or
//! keystrokes costs one frame, and a slow terminal delays the picture and not the keys.

use std::collections::VecDeque;

use crate::event::Mono;
use crate::msg::{Effect, Msg};
use crate::state::Ticked;
use crate::ui::Ui;

/// Frame and tick bookkeeping.
#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    frame_ms: u64,
    last_frame: Option<Mono>,
    /// The UI's clock as of the last [`Pacer::clock`]: the interval the UI asks for counts from it.
    last_clock: Option<Mono>,
    dirty: bool,
}

/// A recorded log played back at a speed (100 is real time). Its own ticks are the clock while it plays; a tick later
/// than the instant asked about holds back everything after it.
#[derive(Debug)]
pub struct Script {
    msgs: VecDeque<Msg>,
    speed: u64,
}

impl Script {
    /// `msgs` to be played at `speed`.
    #[must_use]
    pub fn new(msgs: Vec<Msg>, speed: u64) -> Script {
        Script {
            msgs: msgs.into(),
            speed: speed.max(1),
        }
    }

    /// Whether any message is left.
    #[must_use]
    pub fn playing(&self) -> bool {
        !self.msgs.is_empty()
    }

    /// The next message when it is due at `now`: a recorded tick later than `now` is not.
    fn due(&mut self, now: Mono) -> Option<Msg> {
        match self.msgs.front() {
            Some(Msg::Tick { at }) if *at > now => None,
            Some(_) => self.msgs.pop_front(),
            None => None,
        }
    }

    /// Milliseconds until the next message is due at `now`.
    fn until(&self, now: Mono) -> Option<u64> {
        match self.msgs.front() {
            Some(Msg::Tick { at }) => Some(at.since(now).saturating_mul(100) / self.speed),
            Some(_) => Some(0),
            None => None,
        }
    }
}

impl Pacer {
    /// A pacer that draws at most one frame every `frame_ms` milliseconds.
    #[must_use]
    pub const fn new(frame_ms: u64) -> Pacer {
        Pacer {
            frame_ms,
            last_frame: None,
            last_clock: None,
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

    /// The frame due at `now`, drawn: the bytes that bring the terminal to the UI, or `None` when no frame is due or
    /// the terminal already shows the UI.
    pub fn frame(&mut self, ui: &mut Ui, now: Mono) -> Option<Vec<u8>> {
        if !self.frame_due(now) {
            return None;
        }
        let bytes = ui.render();
        self.presented(now);
        (!bytes.is_empty()).then_some(bytes)
    }

    /// Tells `ui` it is `now`. A frame is wanted when the tick changed what the view shows ([`Ticked::Changed`]), and
    /// the tick that ends a movement is one: after it the UI asks for no clock, and its last frame is drawn here or
    /// nowhere. The UI's answer about the next tick counts from this reading.
    pub fn clock(&mut self, ui: &mut Ui, now: Mono) {
        if ui.tick(now) == Ticked::Changed {
            self.mark_dirty();
        }
        self.last_clock = Some(ui.now());
    }

    /// A message read at `at`, applied the one way every loop applies one: the clock moves to `at` first (never back),
    /// so what the message starts is stamped with the time it was read and not with the last tick before a pause; then
    /// the message is applied, with the instant it was typed for the keys that read it ([`Ui::apply_at`]); a frame is
    /// wanted. Returns what the runtime must do about it.
    pub fn input(&mut self, ui: &mut Ui, msg: Msg, at: Mono) -> Vec<Effect> {
        self.clock(ui, at);
        let effects = ui.apply_at(msg, at);
        self.mark_dirty();
        effects
    }

    /// A recorded message replayed: applied as it is, with no clock of ours, since a log's own ticks are its clock;
    /// a frame is wanted.
    pub fn replay(&mut self, ui: &mut Ui, msg: Msg) -> Vec<Effect> {
        let effects = ui.apply(msg);
        self.mark_dirty();
        effects
    }

    /// One pass of a loop that plays `script` and takes `input` (each message with the instant it was read): the
    /// script's messages that are due go first, then the clock reads `now` unless the script still plays (its ticks
    /// are the clock then), then the input is applied at its instants. Each effect comes with whether the script was
    /// still playing when it was asked for: the log already holds the core's answers to those.
    pub fn pass(
        &mut self,
        ui: &mut Ui,
        script: &mut Script,
        now: Mono,
        input: impl IntoIterator<Item = (Msg, Mono)>,
    ) -> Vec<(Effect, bool)> {
        let mut effects = Vec::new();
        while let Some(msg) = script.due(now) {
            effects.extend(
                self.replay(ui, msg)
                    .into_iter()
                    .map(|effect| (effect, true)),
            );
        }
        let playing = script.playing();
        if !playing {
            self.clock(ui, now);
        }
        for (msg, at) in input {
            effects.extend(
                self.input(ui, msg, at)
                    .into_iter()
                    .map(|effect| (effect, playing)),
            );
        }
        effects
    }

    /// How long a loop that plays `script` may sleep: until a frame, a tick of the UI or the script's next message is
    /// due. While the script plays, its ticks are the clock and the UI's own are not asked for.
    #[must_use]
    pub fn sleep(&self, ui: &Ui, script: &Script, now: Mono) -> Option<u64> {
        let own = self.wait(
            now,
            (!script.playing()).then(|| ui.tick_interval()).flatten(),
        );
        match (script.until(now), own) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// How long the runtime may wait for input before something is due; `None` waits for input alone. The interval the
    /// UI asks for counts from the clock's last reading, whatever woke the loop since: a tick that is asked for at a
    /// counter's next whole second comes then.
    #[must_use]
    pub fn wait(&self, now: Mono, interval: Option<u64>) -> Option<u64> {
        let frame = self.dirty.then(|| {
            self.last_frame
                .map_or(0, |last| (last.0 + self.frame_ms).saturating_sub(now.0))
        });
        let tick = interval.map(|every| {
            self.last_clock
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
    fn the_interval_the_ui_asked_for_counts_from_the_last_clock_reading() {
        // Changed 2026-12-10 (tongs71, item 2): the interval counted from the last tick the pacer judged due, so a
        // counter that turns on the second (an interval of "the time to the next whole second", counted from the UI's
        // clock) came late by what had passed since that tick. Every wake reads the clock, and the UI's answer is from
        // its clock, so it is counted from the last reading.
        let mut glue = Glue::new();
        assert_eq!(
            glue.pacer.wait(Mono(0), Some(80)),
            Some(0),
            "before any reading the first tick is due at once"
        );
        glue.pacer.clock(&mut glue.ui, Mono(30));
        assert_eq!(
            glue.pacer.wait(Mono(30), Some(80)),
            Some(80),
            "the runtime sleeps the interval from the reading"
        );
        assert_eq!(
            glue.pacer.wait(Mono(70), Some(80)),
            Some(40),
            "and less of it as the time passes"
        );
        glue.pacer.clock(&mut glue.ui, Mono(50));
        assert_eq!(
            glue.pacer.wait(Mono(50), Some(80)),
            Some(80),
            "a reading taken for another wake starts the interval again"
        );
        assert_eq!(
            glue.pacer.wait(Mono(0), None),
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
            Glue::in_motion(Motion::Full)
        }

        fn in_motion(motion: Motion) -> Glue {
            Glue {
                ui: Ui::new(Config {
                    cols: 72,
                    rows: 12,
                    theme: Theme::Dark,
                    depth: Depth::TrueColor,
                    motion,
                    keys: Keys::Disambiguated,
                }),
                pacer: Pacer::new(16),
                now: 0,
            }
        }

        /// A message read at `now`.
        fn send(&mut self, msg: Msg) {
            drop(self.pacer.input(&mut self.ui, msg, Mono(self.now)));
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

        /// The elapsed counter the status rule shows, `(3s)`; empty when it shows none.
        fn counter(&self) -> String {
            let rule = self.rule();
            match (rule.find('('), rule.find(')')) {
                (Some(open), Some(close)) if open < close => {
                    rule.get(open..=close).unwrap_or_default().to_owned()
                }
                _ => String::new(),
            }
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
    fn the_tick_that_ends_the_cooling_draws_the_words_it_leaves() {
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
                "{what}: the rule the loop is left blocked on says how long the turn took, not the eyes that show it done: {:?}",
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
    #[test]
    fn a_counter_turns_on_its_second_in_each_state_that_asks_for_the_clock_for_it_alone() {
        // Written before the run: with the ember still (a card armed, the window unfocused, reduced motion) the only
        // thing that moves is a counter, and it turns when a whole second of it has passed. The loop sleeps as long as
        // the UI says and reads the clock on waking; the first reading is 300 ms in, off the second.
        let card = UiEvent::ApprovalRequested {
            id: 1,
            tool: "shell".to_owned(),
            ask: crate::event::Ask::Other {
                summary: "ls".to_owned(),
            },
            always: None,
            guard: None,
        };
        for (what, motion, focused, with_card) in [
            ("an armed card", Motion::Full, true, true),
            ("an unfocused window", Motion::Full, false, false),
            ("reduced motion", Motion::Reduced, true, false),
        ] {
            let mut glue = Glue::in_motion(motion);
            glue.send(Msg::Focus { focused });
            glue.send(Msg::Key(Key::char('q')));
            glue.send(Msg::Key(Key::plain(KeyCode::Enter)));
            if with_card {
                glue.event(card.clone());
            }
            let since = glue.now;
            glue.now += 300;
            glue.send(Msg::Resize { cols: 72, rows: 12 });
            let mut seen = Vec::new();
            while glue.now - since < 4_000 {
                glue.pass();
                seen.push((glue.now - since, glue.counter()));
                let Some(ms) = glue.pacer.wait(Mono(glue.now), glue.ui.tick_interval()) else {
                    panic!("{what}: a running turn asks for the clock");
                };
                glue.now += ms.max(1);
            }
            for second in 1..=3u64 {
                assert!(
                    seen.contains(&(second * 1_000, format!("({second}s)"))),
                    "{what}: the loop wakes exactly {second} s in and the counter says so: {seen:?}"
                );
            }
            assert!(
                seen.iter()
                    .filter(|(age, _)| *age >= 1_000)
                    .all(|(age, _)| age % 1_000 == 0),
                "{what}: once the counter is all that moves, the clock is asked for once a second and on the second: {seen:?}"
            );
        }
    }
    #[test]
    fn a_pass_plays_the_scripts_due_messages_then_reads_the_clock_unless_it_plays_then_applies_the_input_at_its_instants()
     {
        // Written before the run, by the order the demo's loop used to hold inline. While a script plays, its own ticks
        // are the clock: a pass reads none of ours, and a message the person typed moves the clock only to the instant
        // it was read; the effect it asked for is the script's to ignore, which the pass says. Once the script has
        // played out, the pass reads the clock at `now` before the input, and the effect stands.
        let mut glue = Glue::new();
        let mut script = Script::new(
            vec![
                Msg::Focus { focused: false },
                Msg::Tick { at: Mono(500) },
                // The log holds the answer to what the first pass sent: the turn it started ends.
                Msg::Event(UiEvent::TurnEnded { stop: Stop::Done }),
                Msg::Focus { focused: true },
            ],
            100,
        );
        let typed = |text: &str| -> Vec<(Msg, Mono)> {
            let mut keys: Vec<(Msg, Mono)> = text
                .chars()
                .map(|c| (Msg::Key(Key::char(c)), Mono(90)))
                .collect();
            keys.push((Msg::Key(Key::plain(KeyCode::Enter)), Mono(95)));
            keys
        };
        let first = glue
            .pacer
            .pass(&mut glue.ui, &mut script, Mono(100), typed("hi"));
        assert!(
            script.playing(),
            "the recorded tick at 500 holds back what follows it"
        );
        assert_eq!(
            glue.ui.now(),
            Mono(95),
            "a pass over a playing script reads no clock of ours: the typed keys' instants are all that moved it"
        );
        assert_eq!(
            first,
            [(
                Effect::Submit {
                    text: "hi".to_owned()
                },
                true
            )],
            "an effect asked for while the script plays is said to be asked for then"
        );
        let second = glue
            .pacer
            .pass(&mut glue.ui, &mut script, Mono(600), typed("yo"));
        assert!(!script.playing(), "the script played out");
        assert_eq!(
            glue.ui.now(),
            Mono(600),
            "the clock read `now` after the script and before the input, which was read earlier and never moves it back"
        );
        // What the script's own messages asked for comes flagged as the log's (a recorded tick that changed the view asks
        // for a frame); what the input asked for is flagged by whether the script was still playing when it was read.
        let (scripted, asked): (Vec<_>, Vec<_>) =
            second.into_iter().partition(|(_, replayed)| *replayed);
        // 2026-12-11: the script opens with a focus loss and its turn ends in that window, which calls the person back
        // now (`Effect::Notice`, the window rule of `state::window`); before there was no such effect. Derivation: a
        // turn's end out of focus is one notice, the tick that changed the view is one frame, and nothing else is asked.
        assert_eq!(
            scripted,
            [
                (Effect::Redraw, true),
                (Effect::Notice(crate::msg::Notice::TurnEnded), true)
            ],
            "the script's own messages ask for a frame, and the turn that ended out of focus for its notice"
        );
        assert_eq!(
            asked,
            [(
                Effect::Submit {
                    text: "yo".to_owned()
                },
                false
            )],
            "with the script over, the effect stands"
        );
        assert_eq!(
            glue.pacer.sleep(&glue.ui, &script, Mono(600)),
            glue.pacer.wait(Mono(600), glue.ui.tick_interval()),
            "a script that has played out leaves the sleep to the UI's own interval"
        );
    }
}
