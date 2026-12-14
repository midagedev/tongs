use super::{Speed, Totals};
use crate::outcome::{Reused, Usage};
use crate::units::{Millis, Tokens};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requested {
    pub run: u32,
    pub usage: Usage,
    pub speed: Speed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
    requests: Vec<Requested>,
}

impl Ledger {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            requests: Vec::new(),
        }
    }

    pub fn push(&mut self, request: Requested) {
        self.requests.push(request);
    }

    #[must_use]
    pub fn requests(&self) -> &[Requested] {
        &self.requests
    }

    #[must_use]
    pub fn last_run(&self) -> &[Requested] {
        let Some(last) = self.requests.last() else {
            return &[];
        };
        let from = self
            .requests
            .iter()
            .rposition(|request| request.run != last.run)
            .map_or(0, |before| before.saturating_add(1));
        self.requests.get(from..).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub requests: u32,
    pub reused: Option<Tokens>,
    pub computed: Option<Tokens>,
    pub completion: Option<Tokens>,
    pub totals: Totals,
    pub first_token_median: Option<Millis>,
}

impl Summary {
    #[must_use]
    pub fn of(requests: &[Requested]) -> Self {
        let mut summary = Self::default();
        let mut waits: Vec<u64> = Vec::new();
        for request in requests {
            summary.requests = summary.requests.saturating_add(1);
            summary.totals = summary.totals.with(&request.speed);
            if let Reused::Reported { prompt, cached } = request.usage.reused {
                summary.reused = Some(added(summary.reused, cached));
                if let Some(computed) = prompt.checked_sub(cached) {
                    summary.computed = Some(added(summary.computed, computed));
                }
            }
            if let Some(completion) = request.usage.completion {
                summary.completion = Some(added(summary.completion, completion));
            }
            if let Some(wait) = request.speed.first_token {
                waits.push(wait.get());
            }
        }
        crate::sort::ord(&mut waits);
        summary.first_token_median = median(&waits).map(Millis::new);
        summary
    }
}

fn added(sum: Option<Tokens>, more: Tokens) -> Tokens {
    let base = sum.map_or(0, Tokens::get);
    Tokens::new(base.saturating_add(more.get()))
}

fn median(values: &[u64]) -> Option<u64> {
    let middle = values.len() / 2;
    if values.is_empty() {
        None
    } else if !values.len().is_multiple_of(2) {
        values.get(middle).copied()
    } else {
        let low = values.get(middle.checked_sub(1)?).copied()?;
        let high = values.get(middle).copied()?;
        Some(low.saturating_add(high) / 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speed::{Decode, Pace, Prefill, Rate};

    fn pace(tokens: u64, milli: u64) -> Pace {
        Pace {
            tokens: Tokens::new(tokens),
            rate: Rate::try_from(milli).expect("a rate"),
        }
    }

    fn request(run: u32, first_token: Option<u64>) -> Requested {
        Requested {
            run,
            usage: Usage {
                reused: Reused::Reported {
                    prompt: Tokens::new(100),
                    cached: Tokens::new(60),
                },
                completion: Some(Tokens::new(10)),
            },
            speed: Speed {
                first_token: first_token.map(Millis::new),
                decode: Some(Decode::Server(pace(10, 50_000))),
                prompt: Some(Prefill(pace(40, 400_000))),
                wall: Millis::new(300),
            },
        }
    }

    #[test]
    fn the_last_run_is_the_requests_that_carry_the_newest_run_number() {
        let mut ledger = Ledger::new();
        assert!(ledger.last_run().is_empty(), "an empty ledger has no run");
        for run in [1, 1, 2, 2, 2] {
            ledger.push(request(run, Some(100)));
        }
        assert_eq!(ledger.last_run().len(), 3, "the three of run 2");
        assert_eq!(ledger.requests().len(), 5, "and the session holds five");
    }

    #[test]
    fn a_summary_adds_counts_over_the_requests_that_reported_them_and_takes_the_median_wait() {
        let summary = Summary::of(&[
            request(1, Some(100)),
            request(1, Some(900)),
            request(1, None),
            request(2, Some(300)),
        ]);
        assert_eq!(summary.requests, 4, "four requests");
        assert_eq!(summary.reused, Some(Tokens::new(240)), "60 reused each");
        assert_eq!(
            summary.computed,
            Some(Tokens::new(160)),
            "40 computed each, the prompt less what was cached"
        );
        assert_eq!(summary.completion, Some(Tokens::new(40)), "10 written each");
        assert_eq!(
            summary.first_token_median,
            Some(Millis::new(300)),
            "the median of 100, 300 and 900: the request with no first token is left out"
        );
        assert_eq!(
            summary.totals.wall(),
            Millis::new(1_200),
            "four walls of 300 ms"
        );
        assert_eq!(
            summary.totals.first_token(),
            Some(Millis::new(100)),
            "the totals' first token is the first request's"
        );
    }

    #[test]
    fn the_median_of_an_even_count_is_the_mean_of_the_middle_two_rounded_down() {
        assert_eq!(
            median(&[100, 201]),
            Some(150),
            "the mean of 100 and 201, down"
        );
        assert_eq!(median(&[]), None, "nothing has no median");
        assert_eq!(median(&[7]), Some(7), "one value is its own median");
    }
}
