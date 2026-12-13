//! What each answer says of the engine, as pure functions of the bytes and counts it sent back: no clock, no network.

use serde_json::Value;

use super::cases::{TOOL_ARGUMENT, TOOL_NAME, ToolBudget};
use super::{
    CachedSeen, Check, CountSource, Failure, Parallel, PromptCounts, RATE_FLOOR, ReuseSeen,
    STARTUP_FACTOR, Skipped, SpeedSeen, ToolsSeen, UsageSeen,
};
use crate::digest::PrefixDigest;
use crate::engine::openai::{Answer, Completion as Sampled, Report, Reused};
use crate::facts::{Echo, PositiveTokens, ReuseModel};
use crate::outcome::{Digests, Prior, Series, floor};
use crate::units::Tokens;
use crate::wire::{ChatRequest, WireVersion};

/// Wire tokens as the core's: the same count, in the type the facts use.
fn tokens(wire: crate::engine::openai::Tokens) -> Tokens {
    Tokens::new(wire.get())
}

/// Whether the stream carried the usage a request with `include_usage` asks for.
pub(super) fn usage(report: &Report) -> Check<UsageSeen> {
    match (report.usage_prompt, report.usage_completion) {
        (Some(prompt), Some(completion)) => Check::Passed(UsageSeen {
            prompt: tokens(prompt),
            completion: tokens(completion),
        }),
        (None, None) if report.usage_cached.is_none() => Check::Failed(Failure::NoUsage),
        _ => Check::Failed(Failure::UsageIncomplete),
    }
}

/// Whether the server says how much of the prompt it served from its cache, and in which of its two spellings.
pub(super) fn cached(done: &Sampled) -> Check<CachedSeen> {
    let Reused::Reported { prompt, cached } = done.reused else {
        return Check::NotDeclared;
    };
    let from = if done.report.usage_cached.is_some() {
        CountSource::Usage
    } else {
        CountSource::Timings
    };
    Check::Passed(CachedSeen {
        counts: PromptCounts {
            prompt: tokens(prompt),
            cached: tokens(cached),
        },
        from,
    })
}

/// The prompt-processing rate the server's `timings` gave for a request that read its prompt.
pub(super) fn speed(report: &Report) -> Check<SpeedSeen> {
    let Some(timings) = report.timings else {
        return Check::NotDeclared;
    };
    // A rate that rounds down to 0 tokens a second is no rate a time can be divided by (`PrefillRate` is at least 1).
    let Some(rate) = timings.prompt_rate.filter(|rate| rate.get() > 0) else {
        return Check::Failed(Failure::NoRate);
    };
    let computed = timings.prompt_read.map_or(Tokens::new(0), tokens);
    if computed < RATE_FLOOR {
        return Check::Failed(Failure::TooFewTokens { computed });
    }
    Check::Passed(SpeedSeen {
        rate: tokens(rate),
        computed,
        startup: None,
    })
}

/// The prompt rate once a later request that read a prompt has answered: that request's when the first request's rate
/// (`first`) is under a [`STARTUP_FACTOR`]th of it, with the first's kept beside it, else `first` as it was. A later read
/// that is no rate leaves `first` alone, as does a first read that is no rate: this only sets a start-up aside.
pub(super) fn speed_after(first: &Check<SpeedSeen>, later: &Report) -> Check<SpeedSeen> {
    let (Check::Passed(seen), Check::Passed(next)) = (first, speed(later)) else {
        return first.clone();
    };
    if seen.rate.get().saturating_mul(STARTUP_FACTOR) < next.rate.get() {
        return Check::Passed(SpeedSeen {
            startup: Some(seen.rate),
            ..next
        });
    }
    first.clone()
}

/// The digest after each whole-message prefix of the request: element 0 is `d₀`.
fn chain(request: &ChatRequest) -> Vec<PrefixDigest> {
    let mut digests = vec![PrefixDigest::root(
        WireVersion::CURRENT,
        request.header().as_bytes(),
    )];
    for message in request.messages() {
        if let Some(last) = digests.last().copied() {
            digests.push(last.extend(message.as_bytes()));
        }
    }
    digests
}

/// The reuse rule the three counts show, if one of tongs' rules fits them: the slack the exact repeat re-read, as
/// `live-append`, or `whole` when the exact repeat reused nothing (it lacked the first answer) and the extension reused
/// at least what `whole`'s floor says (the same floor a session's verdict reads). Anything else is named, with the
/// numbers, and no rule is made up for it. `cut` is the limit the plain answers were cut at before any text, when the
/// answer the extension sent back was: a rule that fits is then shown with it, and counts that fit none are
/// [`Skipped::CutNoRule`], where an answer with text would be [`Failure::NoRule`].
pub(super) fn reuse(
    base: &ChatRequest,
    extension: &ChatRequest,
    first: PromptCounts,
    repeat: PromptCounts,
    extended: PromptCounts,
    cut: Option<Tokens>,
) -> Check<ReuseSeen> {
    if repeat.cached > repeat.prompt || extended.cached > extended.prompt {
        return Check::Failed(Failure::CachedAbovePrompt);
    }
    if repeat.cached == Tokens::new(0) && extended.cached == Tokens::new(0) {
        return Check::Failed(Failure::NoReuse {
            prompt: repeat.prompt,
        });
    }
    let base_chain = chain(base);
    let extended_chain = chain(extension);
    let Some(base_end) = base_chain.last().copied() else {
        return Check::NotChecked(Skipped::CountsNotReported);
    };
    let held_len = base.messages().len().saturating_add(1);
    let held_chain = extended_chain.get(..=held_len).unwrap_or(&base_chain);
    let prior = |counts: PromptCounts| Prior {
        digest: base_end,
        messages: u32::try_from(base.messages().len()).unwrap_or(u32::MAX),
        prompt: Some(counts.prompt),
        reasoning_after_user: false,
        users: 1,
    };
    let sent = [prior(first), prior(repeat)];
    let series = Series {
        request: &Digests(&extended_chain),
        messages: u32::try_from(extension.messages().len()).unwrap_or(u32::MAX),
        users: 2,
        sent: &sent,
        held: &Digests(held_chain),
    };
    let model = if repeat.cached == Tokens::new(0) {
        ReuseModel::Whole
    } else {
        let slack = repeat.prompt.checked_sub(repeat.cached).unwrap_or_default();
        let Some(slack) = PositiveTokens::new(slack) else {
            // R4 reason: an exact repeat that re-reads nothing is no `live-append` (its slack is at least the last
            // token); no other rule is shown by three counts, so it is named as it is.
            return Check::Failed(Failure::NoRule { repeat, extended });
        };
        ReuseModel::LiveAppend { slack }
    };
    let reached = floor(&series, extended.prompt, model, Echo::default());
    match reached {
        Some(reached) if extended.cached >= reached => Check::Passed(ReuseSeen {
            model,
            first,
            repeat,
            extended,
            cut,
        }),
        // Counts that fit no rule after an answer that was reasoning alone are not the server's failure.
        _ => cut.map_or(
            Check::Failed(Failure::NoRule { repeat, extended }),
            |allowed| {
                Check::NotChecked(Skipped::CutNoRule {
                    allowed,
                    repeat,
                    extended,
                })
            },
        ),
    }
}

/// The finish reason of an answer a token limit ended.
const LENGTH: &str = "length";

/// Whether the answer ended at the limit it was asked with.
fn ended_by_limit(answer: &Answer) -> bool {
    answer.finish.as_deref() == Some(LENGTH)
}

/// Whether a plain answer was cut before it said anything: the limit ended it with no text (reasoning alone, or nothing).
pub(super) fn cut_before_text(answer: &Answer) -> bool {
    ended_by_limit(answer) && answer.text.trim().is_empty()
}

/// Whether the answer is a native call of the offered tool with arguments that parse, and, when two were asked for, how
/// many came. An answer the limit `budget` cut is judged only by what it finished: a whole call stands, and anything the
/// cut could account for (no call, a last call whose arguments stop short, one call where two were asked) is not judged,
/// never read as the model's failure.
pub(super) fn tools(answer: &Answer, two_asked: bool, budget: ToolBudget) -> Check<ToolsSeen> {
    let cut = ended_by_limit(answer);
    let unjudged = Check::NotChecked(Skipped::CutByLimit {
        allowed: budget.allowed(),
    });
    if answer.calls.is_empty() {
        if cut {
            return unjudged;
        }
        let looks_like_a_call = answer.text.contains(TOOL_NAME);
        return Check::Failed(if looks_like_a_call {
            Failure::CallAsText
        } else {
            Failure::NoCall
        });
    }
    for (at, call) in answer.calls.iter().enumerate() {
        let parsed: Option<Value> = serde_json::from_str(&call.arguments).ok();
        let named = parsed
            .as_ref()
            .and_then(|arguments| arguments.get(TOOL_ARGUMENT))
            .is_some_and(Value::is_string);
        if call.name != TOOL_NAME || !named {
            if cut && at + 1 == answer.calls.len() {
                return unjudged;
            }
            return Check::Failed(Failure::BadCall {
                name: call.name.clone(),
                arguments: call.arguments.chars().take(80).collect(),
            });
        }
    }
    let calls = u32::try_from(answer.calls.len()).unwrap_or(u32::MAX);
    if cut && two_asked && calls < 2 {
        return unjudged;
    }
    let parallel = match (two_asked, calls) {
        (false, _) => Parallel::NotAsked,
        (true, 0 | 1) => Parallel::OneCall,
        (true, calls) => Parallel::Seen { calls },
    };
    Check::Passed(ToolsSeen {
        calls,
        parallel,
        clamped: budget.clamped(),
    })
}
