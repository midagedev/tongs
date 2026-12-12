//! What each answer says of the engine, as pure functions of the bytes and counts it sent back: no clock, no network.

use serde_json::Value;

use super::cases::{TOOL_ARGUMENT, TOOL_NAME};
use super::{
    CachedSeen, Check, CountSource, Failure, Parallel, PromptCounts, RATE_FLOOR, ReuseSeen,
    Skipped, SpeedSeen, ToolsSeen, UsageSeen,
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
    })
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
/// `live-append`, kept only when the extension reused at least what that rule's floor says (the same floor a session's
/// verdict reads). Anything else is named, with the numbers, and no rule is made up for it.
pub(super) fn reuse(
    base: &ChatRequest,
    extension: &ChatRequest,
    first: PromptCounts,
    repeat: PromptCounts,
    extended: PromptCounts,
) -> Check<ReuseSeen> {
    if repeat.cached > repeat.prompt || extended.cached > extended.prompt {
        return Check::Failed(Failure::CachedAbovePrompt);
    }
    if repeat.cached == Tokens::new(0) {
        return Check::Failed(Failure::NoReuse {
            prompt: repeat.prompt,
        });
    }
    let slack = repeat.prompt.checked_sub(repeat.cached).unwrap_or_default();
    let Some(slack) = PositiveTokens::new(slack) else {
        // R4 reason: an exact repeat that re-reads nothing is no `live-append` (its slack is at least the last token); no
        // other rule is shown by three counts, so it is named as it is.
        return Check::Failed(Failure::NoRule { repeat, extended });
    };
    let model = ReuseModel::LiveAppend { slack };
    let base_chain = chain(base);
    let extended_chain = chain(extension);
    let Some(base_end) = base_chain.last().copied() else {
        return Check::NotChecked(Skipped::CountsNotReported);
    };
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
        held: &Digests(&base_chain),
    };
    let reached = floor(&series, extended.prompt, model, Echo::default());
    match reached {
        Some(reached) if extended.cached >= reached => Check::Passed(ReuseSeen {
            model,
            first,
            repeat,
            extended,
        }),
        _ => Check::Failed(Failure::NoRule { repeat, extended }),
    }
}

/// Whether the answer is a native call of the offered tool with arguments that parse, and, when two were asked for, how
/// many came.
pub(super) fn tools(answer: &Answer, two_asked: bool) -> Check<ToolsSeen> {
    if answer.calls.is_empty() {
        let looks_like_a_call = answer.text.contains(TOOL_NAME);
        return Check::Failed(if looks_like_a_call {
            Failure::CallAsText
        } else {
            Failure::NoCall
        });
    }
    for call in &answer.calls {
        let parsed: Option<Value> = serde_json::from_str(&call.arguments).ok();
        let named = parsed
            .as_ref()
            .and_then(|arguments| arguments.get(TOOL_ARGUMENT))
            .is_some_and(Value::is_string);
        if call.name != TOOL_NAME || !named {
            return Check::Failed(Failure::BadCall {
                name: call.name.clone(),
                arguments: call.arguments.chars().take(80).collect(),
            });
        }
    }
    let calls = u32::try_from(answer.calls.len()).unwrap_or(u32::MAX);
    let parallel = match (two_asked, calls) {
        (false, _) => Parallel::NotAsked,
        (true, 0 | 1) => Parallel::OneCall,
        (true, calls) => Parallel::Seen { calls },
    };
    Check::Passed(ToolsSeen { calls, parallel })
}
