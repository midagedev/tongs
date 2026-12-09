//! Frame pacing as a pure function of the times it is told: when the runtime must wake, and whether a frame or a tick
//! is due. The runtime reads the clock; this decides.
//!
//! Input is never held for a frame: the runtime reads keys on their own thread and applies every message that has
//! arrived before it draws, so a burst of deltas or keystrokes costs one frame, and a slow terminal delays the picture
//! and not the keys.

use crate::event::Mono;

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
}
