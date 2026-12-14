use ring::rand::{SecureRandom, SystemRandom};

pub trait Jitter: Send + Sync {
    fn below(&self, below: u32) -> u32;
}

#[derive(Debug)]
pub struct RandomJitter {
    random: SystemRandom,
}

impl RandomJitter {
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
            Ok(()) => u32::from_le_bytes(bytes) % below,
            Err(_failed) => below / 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FixedJitter {
    pick: Pick,
}

#[derive(Clone, Copy, Debug)]
enum Pick {
    Middle,
    Lowest,
    Highest,
    At(u32),
}

impl FixedJitter {
    #[must_use]
    pub const fn middle() -> Self {
        Self { pick: Pick::Middle }
    }

    #[must_use]
    pub const fn lowest() -> Self {
        Self { pick: Pick::Lowest }
    }

    #[must_use]
    pub const fn highest() -> Self {
        Self {
            pick: Pick::Highest,
        }
    }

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
