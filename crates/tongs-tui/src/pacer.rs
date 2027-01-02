use std::collections::VecDeque;

use crate::event::Mono;
use crate::msg::{Effect, Msg};
use crate::state::Ticked;
use crate::ui::Ui;

#[derive(Clone, Copy, Debug)]
pub struct Pacer {
    frame_ms: u64,
    last_frame: Option<Mono>,
    last_clock: Option<Mono>,
    dirty: bool,
}

#[derive(Debug)]
pub struct Script {
    msgs: VecDeque<Msg>,
    speed: u64,
}

impl Script {
    #[must_use]
    pub fn new(msgs: Vec<Msg>, speed: u64) -> Script {
        Script {
            msgs: msgs.into(),
            speed: speed.max(1),
        }
    }

    #[must_use]
    pub fn playing(&self) -> bool {
        !self.msgs.is_empty()
    }

    fn due(&mut self, now: Mono) -> Option<Msg> {
        match self.msgs.front() {
            Some(Msg::Tick { at }) if *at > now => None,
            Some(_) => self.msgs.pop_front(),
            None => None,
        }
    }

    fn until(&self, now: Mono) -> Option<u64> {
        match self.msgs.front() {
            Some(Msg::Tick { at }) => Some(at.since(now).saturating_mul(100) / self.speed),
            Some(_) => Some(0),
            None => None,
        }
    }
}

impl Pacer {
    #[must_use]
    pub const fn new(frame_ms: u64) -> Pacer {
        Pacer {
            frame_ms,
            last_frame: None,
            last_clock: None,
            dirty: false,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    #[must_use]
    pub fn frame_due(&self, now: Mono) -> bool {
        self.dirty
            && self
                .last_frame
                .is_none_or(|last| now.since(last) >= self.frame_ms)
    }

    pub fn presented(&mut self, now: Mono) {
        self.dirty = false;
        self.last_frame = Some(now);
    }

    pub fn frame(&mut self, ui: &mut Ui, now: Mono) -> Option<Vec<u8>> {
        if !self.frame_due(now) {
            return None;
        }
        let bytes = ui.render();
        self.presented(now);
        (!bytes.is_empty()).then_some(bytes)
    }

    pub fn clock(&mut self, ui: &mut Ui, now: Mono) {
        if ui.tick(now) == Ticked::Changed {
            self.mark_dirty();
        }
        self.last_clock = Some(ui.now());
    }

    pub fn input(&mut self, ui: &mut Ui, msg: Msg, at: Mono) -> Vec<Effect> {
        self.clock(ui, at);
        let effects = ui.apply_at(msg, at);
        self.mark_dirty();
        effects
    }

    pub fn replay(&mut self, ui: &mut Ui, msg: Msg) -> Vec<Effect> {
        let effects = ui.apply(msg);
        self.mark_dirty();
        effects
    }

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

        fn send(&mut self, msg: Msg) {
            drop(self.pacer.input(&mut self.ui, msg, Mono(self.now)));
        }

        fn event(&mut self, event: UiEvent) {
            self.send(Msg::Event(event));
        }

        fn pass(&mut self) {
            let now = Mono(self.now);
            self.pacer.clock(&mut self.ui, now);
            if self.pacer.frame_due(now) {
                drop(self.ui.render());
                self.pacer.presented(now);
            }
        }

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

        fn shows_the_ui(&mut self) -> bool {
            self.ui.render().is_empty()
        }

        fn rule(&self) -> String {
            let mut buf = Buffer::new(1, 1);
            let frame = view(self.ui.state(), &mut buf);
            (0..frame.rows)
                .rev()
                .map(|y| buf.row_text(y))
                .find(|row| row.contains("───"))
                .unwrap_or_default()
        }

        fn counter(&self) -> String {
            let rule = self.rule();
            if let Some((_, rest)) = rule.split_once("your answer ") {
                return format!("({})", rest.split(' ').next().unwrap_or_default());
            }
            match (rule.find('('), rule.find(')')) {
                (Some(open), Some(close)) if open < close => {
                    rule.get(open..=close).unwrap_or_default().to_owned()
                }
                _ => String::new(),
            }
        }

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
        let mut glue = Glue::new();
        let mut script = Script::new(
            vec![
                Msg::Focus { focused: false },
                Msg::Tick { at: Mono(500) },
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
        let (scripted, asked): (Vec<_>, Vec<_>) =
            second.into_iter().partition(|(_, replayed)| *replayed);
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
