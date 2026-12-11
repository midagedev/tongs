//! The jitter seat: where the run draws the spread of a retry's wait (design §6.3), so that clients a server turned away
//! together do not come back together. The host passes one; [`RandomJitter`] draws from the operating system, and
//! [`FixedJitter`] gives the same draw every time, so a test reads the wait it computed (R18, R42). It is a seat of its
//! own and not the id seat: a draw would use up an id, and a journal that retried would then differ from one that did
//! not.

use ring::rand::{SecureRandom, SystemRandom};

/// Where the run draws a spread from.
pub trait Jitter: Send + Sync {
    /// A number below `below`, as evenly spread as the seat can make it; 0 when `below` is 0 (nothing is below it).
    fn below(&self, below: u32) -> u32;
}

/// The production seat: draws from the operating system's random source.
#[derive(Debug)]
pub struct RandomJitter {
    /// The operating system's source.
    random: SystemRandom,
}

impl RandomJitter {
    /// A seat over the operating system's random source.
    #[must_use]
    pub fn new() -> Self {
        Self {
            random: SystemRandom::new(),
        }
    }
}

impl Default for RandomJitter {
    fn default() -> Self {
        Self::new()
    }
}

impl Jitter for RandomJitter {
    fn below(&self, below: u32) -> u32 {
        if below == 0 {
            return 0;
        }
        let mut bytes = [0_u8; 4];
        match self.random.fill(&mut bytes) {
            // `below` is at most a few thousand, so the bias of the remainder is below 10^-6.
            Ok(()) => u32::from_le_bytes(bytes) % below,
            // A source that fails gives the wait as scheduled: the spread only keeps clients apart, so the wait stays right
            // without it, and a machine whose source fails cannot make an id either (`RandomIds::new` names that failure).
            Err(_failed) => below / 2,
        }
    }
}

/// A test seat: the same draw every time.
#[derive(Clone, Copy, Debug)]
pub struct FixedJitter {
    /// Which draw.
    pick: Pick,
}

/// Which number a [`FixedJitter`] gives out of `0..below`.
#[derive(Clone, Copy, Debug)]
enum Pick {
    /// The middle one: with a spread drawn around the schedule, the schedule itself.
    Middle,
    /// The first: the shortest wait.
    Lowest,
    /// The last: the longest wait.
    Highest,
    /// This one, or the last when `below` does not reach it.
    At(u32),
}

impl FixedJitter {
    /// The middle draw: a scheduled wait stays as scheduled.
    #[must_use]
    pub const fn middle() -> Self {
        Self { pick: Pick::Middle }
    }

    /// The lowest draw: the shortest wait the spread allows.
    #[must_use]
    pub const fn lowest() -> Self {
        Self { pick: Pick::Lowest }
    }

    /// The highest draw: the longest wait the spread allows.
    #[must_use]
    pub const fn highest() -> Self {
        Self {
            pick: Pick::Highest,
        }
    }

    /// This draw, or the highest when the range does not reach it.
    #[must_use]
    pub const fn at(draw: u32) -> Self {
        Self {
            pick: Pick::At(draw),
        }
    }
}

impl Jitter for FixedJitter {
    fn below(&self, below: u32) -> u32 {
        let last = below.saturating_sub(1);
        match self.pick {
            Pick::Middle => last / 2,
            Pick::Lowest => 0,
            Pick::Highest => last,
            Pick::At(draw) => draw.min(last),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_seat_gives_its_pick_inside_the_range() {
        assert_eq!(
            FixedJitter::middle().below(401),
            200,
            "the middle of 0..=400 is 200"
        );
        assert_eq!(FixedJitter::lowest().below(401), 0, "the lowest is 0");
        assert_eq!(
            FixedJitter::highest().below(401),
            400,
            "the highest is the last number below 401"
        );
        assert_eq!(FixedJitter::at(7).below(401), 7, "a pick inside the range");
        assert_eq!(
            FixedJitter::at(900).below(401),
            400,
            "a pick past the range is the last number"
        );
        assert_eq!(
            FixedJitter::highest().below(0),
            0,
            "nothing is below 0, and no draw is made past it"
        );
    }

    #[test]
    fn the_random_seat_stays_below_its_bound() {
        let seat = RandomJitter::new();
        assert_eq!(seat.below(0), 0, "nothing is below 0");
        assert_eq!(seat.below(1), 0, "only 0 is below 1");
        for _ in 0..200 {
            assert!(
                seat.below(401) < 401,
                "a draw is below the bound it was asked for"
            );
        }
    }
}
