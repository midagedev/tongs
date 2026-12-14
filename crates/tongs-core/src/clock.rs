use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::units::{Millis, UnixMillis};

pub trait Clock: Send + Sync {
    fn now(&self) -> UnixMillis;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock seat: the one place tongs-core reads the wall clock (R18)"
    )]
    fn now(&self) -> UnixMillis {
        // WHY: a clock set before 1970 reads as the epoch: `at` is a record for people and orders ids, and nothing in the
        // journal's meaning depends on it.
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        UnixMillis::new(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }
}

#[derive(Debug, Default)]
pub struct FixedClock {
    at: AtomicU64,
}

impl FixedClock {
    #[must_use]
    pub const fn new(at: UnixMillis) -> Self {
        Self {
            at: AtomicU64::new(at.get()),
        }
    }

    pub fn advance(&self, by: Millis) {
        let mut current = self.at.load(Ordering::Relaxed);
        loop {
            let next = current.saturating_add(by.get());
            match self
                .at
                .compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return,
                Err(seen) => current = seen,
            }
        }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> UnixMillis {
        UnixMillis::new(self.at.load(Ordering::Relaxed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_clock_reads_what_it_was_given_until_moved() {
        let clock = FixedClock::new(UnixMillis::new(1_000));
        assert_eq!(
            clock.now(),
            UnixMillis::new(1_000),
            "an unmoved clock repeats its instant"
        );
        clock.advance(Millis::new(5));
        assert_eq!(
            clock.now(),
            UnixMillis::new(1_005),
            "advance moves it by exactly the duration"
        );
    }

    #[test]
    fn the_system_clock_is_after_the_design_date() {
        assert!(
            SystemClock.now() > UnixMillis::new(1_796_774_400_000),
            "the system clock reads milliseconds since the epoch, not seconds"
        );
    }
}
