//! How much of a prompt a server counts as already held: the reuse models, as one pure function.

use crate::units::Tokens;

/// How a server reuses the sequence it holds.
///
/// This mirrors tongs-core's `ReuseModel` (design §4.3) on purpose and does not depend on it: the fake is the
/// independent instrument that the harness's floors are checked against, so it carries its own copy of the four rules.
/// A test that builds a harness fact and a fake from one model writes the pair once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReuseModel {
    /// The slot keeps its last sequence and reuses what a request shares with it, at the granularity of whole messages
    /// (a request that diverges inside a message shares up to the start of that message: the captured servers
    /// disagree about a partial share, bloomery caching 13 tokens of the template's head and `llama-server` none, so
    /// the fake models neither), but re-reads at least `slack` tokens. `slack` is at least 1: an exact repeat re-reads
    /// 1 token on bloomery and 4 on `llama-server` (`tests/shapes`, steps 12, 21, 31), and no engine reads a prompt
    /// with nothing left to read. With a slack of 1 this and [`Grid::MessageStarts`] are the same rule.
    LiveAppend {
        /// The tokens a request re-reads at least; at least 1 ([`FakeError::InvalidReuse`](crate::FakeError) at
        /// start otherwise).
        slack: Tokens,
    },
    /// Reuse stops at a checkpoint of `grid`.
    Checkpoints {
        /// Where the checkpoints are.
        grid: Grid,
    },
    /// All or nothing: only a request holding the whole held sequence, answer included, reuses it, less the 1 token
    /// every request re-reads. A repeat of the last prompt lacks the answer, so it reuses nothing. [u: no captured
    /// server is whole-or-nothing; the 1 token is design §4.3 step 1 applied to the model.]
    Whole,
    /// A hosted prompt cache: nothing under `min` tokens, then whole steps of `step`.
    Granular {
        /// The tokens under which nothing is reused. A reuse starts at `min`.
        min: Tokens,
        /// The size of a step above `min`; at least 1.
        step: Tokens,
    },
}

/// Where a [`ReuseModel::Checkpoints`] server keeps its checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grid {
    /// At message starts: reuse reaches the end of the shared messages, less the one token a request re-reads.
    MessageStarts,
    /// At `first`, `2 * first`, `4 * first` and so on tokens (bloomery's host cache restores at 512 × 2ⁱ).
    Doubling {
        /// The first checkpoint, in tokens; at least 1.
        first: Tokens,
    },
}

impl ReuseModel {
    /// Why this model is not one the fake can run, or `None` when it is.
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

    /// The tokens of a `prompt` the server reuses, given the `shared` tokens its held sequence has in common with the
    /// prompt (the echo's `short_by` already taken off) and whether the prompt `holds_all` of the held sequence.
    ///
    /// Design §4.3, step 3, one rule per variant. `shared` is at most `prompt`.
    pub(crate) fn cached(self, shared: Tokens, prompt: Tokens, holds_all: bool) -> Tokens {
        // A request re-reads its last token, so reuse stops one short of the prompt.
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
                // `step` is at least 1 (`invalid`); a zero step reuses `min` only rather than dividing by zero.
                let steps = (reused.get() - min.get())
                    .checked_div(step.get())
                    .unwrap_or(0);
                Tokens::new(min.get().saturating_add(step.get().saturating_mul(steps)))
            }
        }
    }
}

/// The largest of `first`, `2 * first`, `4 * first`, … that is at most `limit`, or none.
fn largest_checkpoint(first: Tokens, limit: Tokens) -> Tokens {
    let mut best = Tokens::new(0);
    let mut next = first.get();
    while next <= limit.get() {
        best = Tokens::new(next);
        match next.checked_mul(2) {
            Some(doubled) if doubled > next => next = doubled,
            // A first checkpoint of 0 never grows, and a doubling past `usize` is past every limit.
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

    /// One row of a table worked by hand from design §4.3 step 3: the model, the tokens shared with the held
    /// sequence, the prompt's tokens, whether the request holds every held unit, the expected cached tokens and why.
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

    /// RE-PIN(2026-12-09): the first fake let `LiveAppend { slack: 0 }` run, which reports a prompt wholly cached. Design
    /// §4.3 says the slack is at least 1, and every captured row has cached below the prompt (`tests/shapes`: 4 on
    /// `llama-server`, 1 on bloomery, on every repeat).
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
