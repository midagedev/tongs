use crate::units::Tokens;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReuseModel {
    LiveAppend { slack: Tokens },
    Checkpoints { grid: Grid },
    Whole,
    Granular { min: Tokens, step: Tokens },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid {
    MessageStarts,
    Doubling { first: Tokens },
}

impl ReuseModel {
    pub(crate) fn invalid(self) -> Option<&'static str> {
        match self {
            Self::LiveAppend { slack } if slack.get() == 0 => Some(
                "a live-append slot re-reads at least 1 token, so its slack is at least 1 (design §4.3)",
            ),
            Self::Checkpoints {
                grid: Grid::Doubling { first },
            } if first.get() == 0 => {
                Some("a doubling grid needs a first checkpoint of at least 1 token")
            }
            Self::Granular { step, .. } if step.get() == 0 => {
                Some("a granular cache needs a step of at least 1 token")
            }
            Self::LiveAppend { .. }
            | Self::Checkpoints { .. }
            | Self::Whole
            | Self::Granular { .. } => None,
        }
    }

    pub(crate) fn cached(self, shared: Tokens, prompt: Tokens, holds_all: bool) -> Tokens {
        let reachable = shared.min(prompt.saturating_sub(Tokens::new(1)));
        match self {
            Self::LiveAppend { slack } => shared.min(prompt.saturating_sub(slack)),
            Self::Checkpoints {
                grid: Grid::MessageStarts,
            } => reachable,
            Self::Checkpoints {
                grid: Grid::Doubling { first },
            } => largest_checkpoint(first, reachable),
            Self::Whole => {
                if holds_all {
                    reachable
                } else {
                    Tokens::new(0)
                }
            }
            Self::Granular { min, step } => {
                let reused = shared.min(prompt);
                if reused < min {
                    return Tokens::new(0);
                }
                // WHY: `step` is at least 1 (`invalid`); a zero step reuses `min` only rather than dividing by zero.
                let steps = (reused.get() - min.get())
                    .checked_div(step.get())
                    .unwrap_or(0);
                Tokens::new(min.get().saturating_add(step.get().saturating_mul(steps)))
            }
        }
    }
}

fn largest_checkpoint(first: Tokens, limit: Tokens) -> Tokens {
    let mut best = Tokens::new(0);
    let mut next = first.get();
    while next <= limit.get() {
        best = Tokens::new(next);
        match next.checked_mul(2) {
            Some(doubled) if doubled > next => next = doubled,
            Some(_) | None => break,
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(count: usize) -> Tokens {
        Tokens::new(count)
    }

    type Row = (ReuseModel, usize, usize, bool, usize, &'static str);

    fn check(table: &[Row]) {
        for (model, shared, prompt, holds_all, expected, why) in table {
            assert_eq!(
                model.cached(t(*shared), t(*prompt), *holds_all),
                t(*expected),
                "{model:?} shared {shared} of {prompt}: {why}"
            );
        }
    }

    #[test]
    fn live_append_re_reads_its_slack_at_the_end_of_the_prompt() {
        let live = |slack| ReuseModel::LiveAppend { slack: t(slack) };
        check(&[
            (
                live(1),
                100,
                100,
                true,
                99,
                "an exact repeat re-reads one token: P - slack",
            ),
            (live(3), 100, 100, true, 97, "slack 3 re-reads three"),
            (
                live(1),
                60,
                100,
                true,
                60,
                "an extension holds what it shares, under P - slack",
            ),
            (
                live(1),
                60,
                61,
                true,
                60,
                "one new token still leaves the shared 60 whole",
            ),
            (
                live(9),
                60,
                62,
                true,
                53,
                "a large slack bites into the shared part: P - slack",
            ),
            (live(1), 0, 100, true, 0, "nothing shared, nothing reused"),
            (
                live(5),
                3,
                3,
                true,
                0,
                "a prompt shorter than the slack reuses nothing",
            ),
        ]);
    }

    #[test]
    fn checkpoints_reuse_the_largest_one_inside_the_shared_prefix() {
        let starts = ReuseModel::Checkpoints {
            grid: Grid::MessageStarts,
        };
        let doubling = |first| ReuseModel::Checkpoints {
            grid: Grid::Doubling { first: t(first) },
        };
        check(&[
            (
                starts,
                100,
                100,
                true,
                99,
                "message starts: min(c, P - 1) on a repeat",
            ),
            (
                starts,
                40,
                100,
                true,
                40,
                "message starts: an extension holds all it shares",
            ),
            (
                doubling(8),
                100,
                100,
                true,
                64,
                "8, 16, 32, 64 fit under 99; 128 does not",
            ),
            (
                doubling(8),
                40,
                100,
                true,
                32,
                "under 40 the largest checkpoint is 32",
            ),
            (
                doubling(8),
                7,
                100,
                true,
                0,
                "under the first checkpoint nothing is reused",
            ),
            (
                doubling(8),
                65,
                65,
                true,
                64,
                "an exact repeat of 65 reaches 64, the checkpoint at its limit",
            ),
        ]);
    }

    #[test]
    fn a_whole_cache_holds_the_sequence_or_nothing() {
        check(&[
            (
                ReuseModel::Whole,
                100,
                130,
                true,
                100,
                "the request holds the whole held sequence",
            ),
            (
                ReuseModel::Whole,
                90,
                130,
                false,
                0,
                "a request short of the held sequence reuses nothing",
            ),
            (
                ReuseModel::Whole,
                100,
                100,
                true,
                99,
                "a request that is the whole held sequence and no more still re-reads its last token",
            ),
            (
                ReuseModel::Whole,
                0,
                1,
                true,
                0,
                "a one-token prompt has nothing left to reuse",
            ),
        ]);
    }

    #[test]
    fn a_granular_cache_reuses_in_whole_steps_over_its_minimum() {
        let granular = ReuseModel::Granular {
            min: t(1024),
            step: t(128),
        };
        check(&[
            (granular, 1023, 2000, true, 0, "under min nothing"),
            (granular, 1024, 2000, true, 1024, "at min the reuse starts"),
            (
                granular,
                1151,
                2000,
                true,
                1024,
                "127 over min is not a whole step",
            ),
            (granular, 1152, 2000, true, 1152, "one whole step over min"),
            (
                granular,
                5000,
                2000,
                true,
                1920,
                "shared is held to the prompt: 1024 + 7 * 128",
            ),
        ]);
    }

    // RE-PIN(2026-12-09): the first fake let `LiveAppend { slack: 0 }` run, which reports a prompt wholly cached. Design
    // §4.3 says the slack is at least 1, and every captured row has cached below the prompt (`tests/shapes`: 4 on
    // `llama-server`, 1 on bloomery, on every repeat).
    #[test]
    fn a_model_the_fake_cannot_run_is_named() {
        let zero_first = ReuseModel::Checkpoints {
            grid: Grid::Doubling { first: t(0) },
        };
        let zero_step = ReuseModel::Granular {
            min: t(1),
            step: t(0),
        };
        assert!(
            zero_first.invalid().is_some(),
            "a doubling grid from 0 never grows"
        );
        assert!(zero_step.invalid().is_some(), "a zero step divides by zero");
        assert!(
            ReuseModel::LiveAppend { slack: t(0) }.invalid().is_some(),
            "a slot that re-reads nothing reports a prompt wholly cached, which no engine does"
        );
        for model in [
            ReuseModel::LiveAppend { slack: t(1) },
            ReuseModel::Whole,
            ReuseModel::Checkpoints {
                grid: Grid::MessageStarts,
            },
        ] {
            assert!(model.invalid().is_none(), "{model:?} runs as it is");
        }
    }

    #[test]
    fn arithmetic_on_extreme_counts_does_not_overflow() {
        let model = ReuseModel::Granular {
            min: t(1),
            step: t(2),
        };
        assert_eq!(
            model.cached(t(usize::MAX), t(usize::MAX), true),
            t(usize::MAX),
            "1 plus 2 * ((MAX - 1) / 2) is MAX, with no overflow on the way"
        );
        let grid = ReuseModel::Checkpoints {
            grid: Grid::Doubling { first: t(1) },
        };
        let largest = 1_usize << (usize::BITS - 1);
        assert_eq!(
            grid.cached(t(usize::MAX), t(usize::MAX), true),
            t(largest),
            "the doubling stops before it overflows"
        );
    }
}
