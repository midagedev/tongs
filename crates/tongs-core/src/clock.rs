//! The clock seat (design §4.1): the one place tongs-core reads the wall clock, so a test that installs
//! [`FixedClock`] writes the same `at` into every entry on every run (R18).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::units::{Millis, UnixMillis};

/// Where tongs-core reads the time. The host passes one in its configuration; nothing else in the crate reads a clock.
pub trait Clock: Send + Sync {
    /// The current instant, in milliseconds since the Unix epoch.
    fn now(&self) -> UnixMillis;
}

/// The machine's wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "the clock seat: the one place tongs-core reads the wall clock (R18)"
    )]
    fn now(&self) -> UnixMillis {
        // A clock set before 1970 reads as the epoch: `at` is a record for people and orders ids, and nothing in the
        // journal's meaning depends on it (R4: the one-line reason for `unwrap_or_default`).
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        UnixMillis::new(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }
}

/// A clock a test sets: it reads the instant it was given until the test moves it. Cloned handles are separate
/// clocks; share one through an `Arc` to move the time a harness reads.
#[derive(Debug, Default)]
pub struct FixedClock {
    /// The instant, shared by `now` and `advance`; an atomic because the seat is `Sync` and read from any task.
    at: AtomicU64,
}

impl FixedClock {
    /// A clock that reads `at` until it is moved.
    #[must_use]
    pub const fn new(at: UnixMillis) -> Self {
        Self {
            at: AtomicU64::new(at.get()),
        }
    }

    /// Moves the clock forward by `by`, saturating at the largest instant.
    pub fn advance(&self, by: Millis) {
        // A compare-and-swap loop rather than `fetch_add`, which would wrap past the largest instant.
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
        // 2026-12-09T00:00:00Z: the clock of any machine running this test is later.
        assert!(
            SystemClock.now() > UnixMillis::new(1_796_774_400_000),
            "the system clock reads milliseconds since the epoch, not seconds"
        );
    }
}
