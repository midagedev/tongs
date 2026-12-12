#![cfg(test)]
//! The floor and the verdict as pure functions (design §4.3), table-tested on the M0 worked example (design §15.3:
//! `no_floor`, `met`, `not_reported`, `met`, `met` under every reuse model) and on the edge cases: an exact repeat
//! re-reads its last token, a template that strips past reasoning, counts absent, counts from `timings` only.

use tongs_core::digest::PrefixDigest;
use tongs_core::facts::{
    Echo, EngineFacts, Fact, Grid, PastReasoning, PositiveTokens, ReuseModel, Tenancy,
};
use tongs_core::outcome::{
    Counts, CountsError, Digests, Prior, Reused, Series, TimingCounts, UsageCounts, Verdict, floor,
    verdict,
};
use tongs_core::units::Tokens;
use tongs_core::wire::WireVersion;

fn t(n: u64) -> Tokens {
    Tokens::new(n)
}

fn positive(n: u64) -> PositiveTokens {
    PositiveTokens::new(t(n)).unwrap()
}

/// The digests of a list of messages: element `i` is the digest after `i` of them.
fn chain(messages: &[&str]) -> Vec<PrefixDigest> {
    let mut digests = vec![PrefixDigest::root(WireVersion::V1, b"{}")];
    for message in messages {
        let last = *digests.last().unwrap();
        digests.push(last.extend(message.as_bytes()));
    }
    digests
}

/// A request of the first `len` messages of `chain`, with its reported prompt count, `users` user entries and
/// whether reasoning follows its last user message.
fn prior(
    chain: &[PrefixDigest],
    len: u32,
    prompt: Option<u64>,
    users: u32,
    reasoning: bool,
) -> Prior {
    Prior {
        digest: chain[len as usize],
        messages: len,
        prompt: prompt.map(t),
        reasoning_after_user: reasoning,
        users,
    }
}

fn facts(reuse: Option<ReuseModel>, tenancy: Tenancy, echo: Echo) -> EngineFacts {
    EngineFacts {
        reuse: reuse.map(Fact::configured),
        echo: Fact::configured(echo),
        tenancy: Fact::configured(tenancy),
        prefill: None,
        budget: None,
    }
}

fn reported(prompt: u64, cached: u64) -> Reused {
    Reused::Reported {
        prompt: t(prompt),
        cached: t(cached),
    }
}

/// The M0 script's lists (design §15.3): a system message, three prompts and a cancelled turn resumed, then a fourth.
/// `held` is L's list plus its answer for an answered L, L's list alone after the cancelled one.
struct M0 {
    full: Vec<PrefixDigest>,
}

impl M0 {
    fn new() -> Self {
        Self {
            full: chain(&["s", "u1", "a1", "u2", "a2", "u3", "a3", "u4"]),
        }
    }

    /// The verdicts of the five model turns with `cached` reported for each answered one, under `facts`.
    fn verdicts(&self, facts: &EngineFacts, cached: [u64; 4]) -> Vec<Verdict> {
        let full = &self.full;
        // Prompts: 30, 52, cancelled (no counts), 77 (the resume, an exact repeat), 97.
        let sent = [
            prior(full, 2, Some(30), 1, false),
            prior(full, 4, Some(52), 2, false),
            prior(full, 6, None, 3, false),
            prior(full, 6, Some(77), 3, false),
        ];
        let turn = |n: usize, messages: u32, users: u32, held: &[PrefixDigest], reused: Reused| {
            let series = Series {
                request: &Digests(&full[..=messages as usize]),
                messages,
                users,
                sent: &sent[..n],
                held: &Digests(held),
            };
            verdict(&series, reused, None, facts)
        };
        vec![
            turn(0, 2, 1, &[], reported(30, cached[0])),
            turn(1, 4, 2, &full[..=3], reported(52, cached[1])),
            turn(2, 6, 3, &full[..=5], Reused::NotReported),
            turn(3, 6, 3, &full[..=6], reported(77, cached[2])),
            turn(4, 8, 4, &full[..=7], reported(97, cached[3])),
        ]
    }
}

fn met(floor: u64, cached: u64) -> Verdict {
    Verdict::Met {
        floor: t(floor),
        cached: t(cached),
    }
}

#[test]
fn the_m0_example_is_no_floor_met_not_reported_met_met_under_every_model() {
    let m0 = M0::new();
    // What a server running each model reuses: the first turn nothing, then the held prefix.
    let cached = [0, 40, 76, 89];
    let rows: [(ReuseModel, [u64; 3]); 6] = [
        // The floors of turns 2, 4 (the resume) and 5.
        (ReuseModel::LiveAppend { slack: positive(4) }, [30, 73, 77]),
        (ReuseModel::LiveAppend { slack: positive(1) }, [30, 76, 77]),
        (
            ReuseModel::Checkpoints {
                grid: Grid::MessageStarts,
            },
            [30, 76, 77],
        ),
        (
            ReuseModel::Checkpoints {
                grid: Grid::Doubling { first: positive(8) },
            },
            [16, 64, 64],
        ),
        // Whole: the resume's L is the cancelled request, whose answer N's list cannot hold.
        (ReuseModel::Whole, [30, 0, 77]),
        (
            ReuseModel::Granular {
                min: t(16),
                step: positive(8),
            },
            [24, 72, 72],
        ),
    ];
    for (model, floors) in rows {
        let verdicts = m0.verdicts(
            &facts(Some(model), Tenancy::Shared, Echo::default()),
            cached,
        );
        assert_eq!(
            verdicts,
            vec![
                Verdict::NoFloor,
                met(floors[0], 40),
                Verdict::NotReported,
                met(floors[1], 76),
                met(floors[2], 89),
            ],
            "{model}"
        );
        let names: Vec<&str> = verdicts.iter().map(Verdict::name).collect();
        assert_eq!(
            names,
            ["no_floor", "met", "not_reported", "met", "met"],
            "{model}"
        );
    }
}

#[test]
fn the_m0_resume_below_its_floor_is_missed_exclusive_unknown_shared_displaced_named() {
    let m0 = M0::new();
    let live = Some(ReuseModel::LiveAppend { slack: positive(1) });
    // A server that kept nothing for the resume (a `Whole` server whose slot held the cancelled answer).
    let cached = [0, 40, 0, 89];
    let exclusive = m0.verdicts(&facts(live, Tenancy::Exclusive, Echo::default()), cached);
    let shared = m0.verdicts(&facts(live, Tenancy::Shared, Echo::default()), cached);
    assert_eq!(
        exclusive[3],
        Verdict::Missed {
            floor: t(76),
            cached: t(0)
        }
    );
    assert_eq!(
        shared[3],
        Verdict::Unknown {
            floor: t(76),
            cached: t(0)
        }
    );

    let full = &m0.full;
    let sent = [prior(full, 6, None, 3, false)];
    let series = Series {
        request: &Digests(&full[..=6]),
        messages: 6,
        users: 3,
        sent: &sent,
        held: &Digests(&full[..=6]),
    };
    assert_eq!(
        verdict(
            &series,
            reported(77, 0),
            Some("evicted"),
            &facts(live, Tenancy::Exclusive, Echo::default())
        ),
        Verdict::Displaced {
            floor: t(76),
            cached: t(0),
            why: "evicted".into()
        }
    );
}

#[test]
fn without_a_reuse_fact_every_line_with_counts_is_no_floor() {
    let verdicts = M0::new().verdicts(
        &facts(None, Tenancy::Exclusive, Echo::default()),
        [0, 40, 76, 89],
    );
    assert_eq!(
        verdicts,
        vec![
            Verdict::NoFloor,
            Verdict::NoFloor,
            Verdict::NotReported,
            Verdict::NoFloor,
            Verdict::NoFloor
        ]
    );
}

#[test]
fn an_exact_repeat_re_reads_its_last_token() {
    let full = chain(&["s", "u1"]);
    let sent = [prior(&full, 2, Some(30), 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 2,
        users: 1,
        sent: &sent,
        held: &Digests(&full[..]),
    };
    let slack = |n| ReuseModel::LiveAppend { slack: positive(n) };
    // c = P for an exact repeat: the floor is P − slack, never P.
    assert_eq!(
        floor(&series, t(30), slack(1), Echo::default()),
        Some(t(29))
    );
    assert_eq!(
        floor(&series, t(30), slack(5), Echo::default()),
        Some(t(25))
    );
    let starts = ReuseModel::Checkpoints {
        grid: Grid::MessageStarts,
    };
    assert_eq!(floor(&series, t(30), starts, Echo::default()), Some(t(29)));
    // An echo gap does not apply to a repeat: no answer of its is sent back.
    let echo = Echo {
        short_by: t(3),
        past_reasoning: PastReasoning::Rendered,
    };
    assert_eq!(floor(&series, t(30), slack(1), echo), Some(t(29)));
    // A one-token prompt re-reads it: the floor stops at 0.
    assert_eq!(floor(&series, t(1), slack(4), Echo::default()), Some(t(0)));
}

#[test]
fn an_echo_short_by_lowers_the_estimate_of_an_extension() {
    let full = chain(&["s", "u1", "a1", "u2"]);
    let sent = [prior(&full, 2, Some(30), 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 4,
        users: 2,
        sent: &sent,
        held: &Digests(&full[..=3]),
    };
    let echo = Echo {
        short_by: t(3),
        past_reasoning: PastReasoning::Rendered,
    };
    let model = ReuseModel::LiveAppend { slack: positive(1) };
    assert_eq!(floor(&series, t(52), model, echo), Some(t(27)));
    // `Whole` backs nothing when the echo is short: the held sequence is not what N's list holds.
    assert_eq!(floor(&series, t(52), ReuseModel::Whole, echo), Some(t(0)));
}

#[test]
fn a_template_that_strips_past_reasoning_disqualifies_a_list_with_reasoning_after_its_user() {
    // R = [s, u1, a1(reasoning), tool]: reasoning after its last user message. N adds u2.
    let full = chain(&["s", "u1", "a1+reasoning", "t1", "a2", "u2"]);
    let r = prior(&full, 4, Some(40), 1, true);
    let l = prior(&full, 4, Some(40), 1, true);
    let sent = [r, l];
    let model = ReuseModel::LiveAppend { slack: positive(1) };
    let (list, held) = (Digests(&full[..]), Digests(&full[..=5]));
    let n = |users| Series {
        request: &list,
        messages: 6,
        users,
        sent: &sent,
        held: &held,
    };
    let dropped = Echo {
        short_by: t(0),
        past_reasoning: PastReasoning::Dropped,
    };
    // N adds a user message after R: the template drops a1's reasoning, so R's prefix breaks; nothing qualifies.
    assert_eq!(floor(&n(2), t(70), model, dropped), None);
    assert_eq!(
        verdict(
            &n(2),
            reported(70, 10),
            None,
            &facts(Some(model), Tenancy::Exclusive, dropped)
        ),
        Verdict::NoFloor
    );
    // A template that renders past reasoning keeps it: R qualifies.
    assert_eq!(floor(&n(2), t(70), model, Echo::default()), Some(t(40)));
    // N adds no user message (a tool turn continues): R qualifies under `Dropped` too.
    assert_eq!(floor(&n(1), t(70), model, dropped), Some(t(40)));
}

#[test]
fn a_request_off_n_s_list_or_off_l_s_answer_does_not_qualify() {
    let n_list = chain(&["s", "u1", "a1", "u2"]);
    let other = chain(&["s", "u1-edited"]);
    let sent = [prior(&other, 2, Some(30), 1, false)];
    let series = Series {
        request: &Digests(&n_list[..]),
        messages: 4,
        users: 2,
        sent: &sent,
        held: &Digests(&other[..]),
    };
    let model = ReuseModel::LiveAppend { slack: positive(1) };
    assert_eq!(floor(&series, t(52), model, Echo::default()), None);

    // R is a prefix of N but not of L's list plus answer (L answered on another branch).
    let branch = chain(&["s", "u1", "b1"]);
    let sent = [
        prior(&n_list, 2, Some(30), 1, false),
        prior(&branch, 3, Some(35), 1, false),
    ];
    let series = Series {
        request: &Digests(&n_list[..]),
        messages: 4,
        users: 2,
        sent: &sent,
        held: &Digests(&branch[..]),
    };
    // [s, u1] is a prefix of both: it qualifies; L's own list [s, u1, b1] is not N's.
    assert_eq!(floor(&series, t(52), model, Echo::default()), Some(t(30)));
}

#[test]
fn an_off_path_request_without_counts_gives_no_estimate_unless_repeated() {
    let full = chain(&["s", "u1", "a1", "u2"]);
    let sent = [prior(&full, 2, None, 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 4,
        users: 2,
        sent: &sent,
        held: &Digests(&full[..=2]),
    };
    let model = ReuseModel::LiveAppend { slack: positive(1) };
    assert_eq!(floor(&series, t(52), model, Echo::default()), None);
    assert_eq!(
        verdict(
            &series,
            reported(52, 0),
            None,
            &facts(Some(model), Tenancy::Exclusive, Echo::default())
        ),
        Verdict::NoFloor
    );
}

#[test]
fn granular_and_doubling_round_down_to_their_grids() {
    let full = chain(&["s", "u1"]);
    let sent = [prior(&full, 2, Some(1_000), 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 2,
        users: 1,
        sent: &sent,
        held: &Digests(&full[..]),
    };
    let granular = |min, step| ReuseModel::Granular {
        min: t(min),
        step: positive(step),
    };
    // An exact repeat of 1,000 tokens: c = P = 1,000.
    assert_eq!(
        floor(&series, t(1_000), granular(1_024, 128), Echo::default()),
        Some(t(0))
    );
    assert_eq!(
        floor(&series, t(1_000), granular(512, 128), Echo::default()),
        Some(t(896))
    );
    assert_eq!(
        floor(&series, t(1_000), granular(1_000, 128), Echo::default()),
        Some(t(1_000))
    );
    let doubling = |first| ReuseModel::Checkpoints {
        grid: Grid::Doubling {
            first: positive(first),
        },
    };
    // min(c, P − 1) = 999: the largest 512·2ⁱ at most 999 is 512; 1,024 is above it.
    assert_eq!(
        floor(&series, t(1_000), doubling(512), Echo::default()),
        Some(t(512))
    );
    assert_eq!(
        floor(&series, t(1_000), doubling(1_000), Echo::default()),
        Some(t(0))
    );
    assert_eq!(
        floor(&series, t(1_000), doubling(1), Echo::default()),
        Some(t(512))
    );
}

#[test]
fn counts_absent_are_not_reported_and_never_read_as_zero() {
    let full = chain(&["s", "u1"]);
    let sent = [prior(&full, 2, Some(30), 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 2,
        users: 1,
        sent: &sent,
        held: &Digests(&full[..]),
    };
    let live = facts(
        Some(ReuseModel::LiveAppend { slack: positive(1) }),
        Tenancy::Exclusive,
        Echo::default(),
    );
    let none = Counts::default().reused().unwrap();
    assert_eq!(none, Reused::NotReported);
    assert_eq!(verdict(&series, none, None, &live), Verdict::NotReported);
    // `usage` without `cached_tokens` and no `timings` reports nothing.
    let half = Counts {
        usage: Some(UsageCounts {
            prompt: t(30),
            cached: None,
        }),
        timings: None,
    };
    assert_eq!(half.reused().unwrap(), Reused::NotReported);
    assert_eq!(Reused::NotReported.reread(), None);
}

#[test]
fn counts_from_timings_only_give_prompt_as_computed_plus_reused() {
    let timings = Counts {
        usage: Some(UsageCounts {
            prompt: t(5),
            cached: None,
        }),
        timings: Some(TimingCounts {
            prompt_n: t(1),
            cache_n: t(29),
        }),
    };
    let reused = timings.reused().unwrap();
    assert_eq!(reused, reported(30, 29));
    assert_eq!(reused.reread(), Some(t(1)));
    let full = chain(&["s", "u1"]);
    let sent = [prior(&full, 2, Some(30), 1, false)];
    let series = Series {
        request: &Digests(&full[..]),
        messages: 2,
        users: 1,
        sent: &sent,
        held: &Digests(&full[..]),
    };
    let live = facts(
        Some(ReuseModel::LiveAppend { slack: positive(1) }),
        Tenancy::Exclusive,
        Echo::default(),
    );
    assert_eq!(verdict(&series, reused, None, &live), met(29, 29));
    // `usage` with both counts wins over `timings`.
    let both = Counts {
        usage: Some(UsageCounts {
            prompt: t(30),
            cached: Some(t(20)),
        }),
        ..timings
    };
    assert_eq!(both.reused().unwrap(), reported(30, 20));
}

#[test]
fn counts_that_cannot_be_read_are_named() {
    let above = Counts {
        usage: Some(UsageCounts {
            prompt: t(10),
            cached: Some(t(11)),
        }),
        timings: None,
    };
    assert_eq!(
        above.reused(),
        Err(CountsError::CachedAbovePrompt {
            prompt: t(10),
            cached: t(11)
        })
    );
    let overflow = Counts {
        usage: None,
        timings: Some(TimingCounts {
            prompt_n: t(u64::MAX),
            cache_n: t(1),
        }),
    };
    assert!(matches!(
        overflow.reused(),
        Err(CountsError::Overflow { .. })
    ));
    assert!(
        above
            .reused()
            .unwrap_err()
            .to_string()
            .starts_with("cached_above_prompt: ")
    );
}

#[test]
fn the_first_request_to_an_engine_has_no_floor() {
    let full = chain(&["s", "u1"]);
    let series = Series {
        request: &Digests(&full[..]),
        messages: 2,
        users: 1,
        sent: &[],
        held: &Digests(&[]),
    };
    let model = ReuseModel::LiveAppend { slack: positive(1) };
    assert_eq!(floor(&series, t(30), model, Echo::default()), None);
}
