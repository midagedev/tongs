use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::entry::{Entry, EntryBody};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::speed::{Decode, Ledger, Prefill, Requested, Source, Speed, Summary, Totals};
use tongs_core::units::{Millis, Tokens};
use tongs_tui::{
    DecodeRate, Figures, RateSource, StatsCard, StatsRequest, StatsSession, Tokens as UiTokens,
};

fn figures(
    decode: Option<Decode>,
    prompt: Option<Prefill>,
    first_token: Option<Millis>,
) -> Figures {
    Figures {
        decode: decode.map(|decode| DecodeRate {
            milli: decode.pace().rate.milli(),
            source: match decode.source() {
                Source::Server => RateSource::Server,
                Source::Clock => RateSource::Clock,
            },
            sample: decode.is_sample(),
        }),
        prompt_milli: prompt.map(|prompt| prompt.0.rate.milli()),
        prompt_sample: prompt.is_some_and(Prefill::is_sample),
        first_token_ms: first_token.map(Millis::get),
    }
}

pub(crate) fn totals_figures(totals: &Totals) -> Figures {
    figures(totals.decode(), totals.prompt(), totals.first_token())
}

pub(crate) const fn is_measured(figures: &Figures) -> bool {
    figures.decode.is_some() || figures.prompt_milli.is_some() || figures.first_token_ms.is_some()
}

pub(crate) fn json(
    decode: Option<Decode>,
    prompt: Option<Prefill>,
    first_token: Option<Millis>,
) -> Value {
    json!({
        "decode_tps": decode.map(|decode| decode.pace().rate.per_second()),
        "decode_source": decode.map(|decode| decode.source().name()),
        "decode_sample": decode.map(Decode::is_sample),
        "prompt_tps": prompt.map(|prompt| prompt.0.rate.per_second()),
        "prompt_source": prompt.map(|prompt| prompt.source().name()),
        "prompt_sample": prompt.map(Prefill::is_sample),
        "first_token_ms": first_token.map(Millis::get),
    })
}

pub(crate) fn request_json(speed: Option<&Speed>) -> Value {
    speed.map_or(Value::Null, |speed| {
        json(speed.decode, speed.prompt, speed.first_token)
    })
}

pub(crate) fn totals_json(totals: &Totals) -> Value {
    json(totals.decode(), totals.prompt(), totals.first_token())
}

const fn ui(tokens: Tokens) -> UiTokens {
    UiTokens(tokens.get())
}

fn reuse(usage: &Usage) -> (Option<Tokens>, Option<Tokens>) {
    match usage.reused {
        Reused::Reported { prompt, cached } => (Some(cached), prompt.checked_sub(cached)),
        Reused::NotReported => (None, None),
    }
}

pub(crate) fn card(ledger: &Ledger) -> StatsCard {
    let last_run = ledger
        .last_run()
        .iter()
        .map(|request| {
            let (reused, computed) = reuse(&request.usage);
            StatsRequest {
                reused: reused.map(ui),
                computed: computed.map(ui),
                completion: request.usage.completion.map(ui),
                figures: figures(
                    request.speed.decode,
                    request.speed.prompt,
                    request.speed.first_token,
                ),
                wall_ms: request.speed.wall.get(),
            }
        })
        .collect();
    let summary = Summary::of(ledger.requests());
    StatsCard {
        last_run,
        session: StatsSession {
            requests: summary.requests,
            reused: summary.reused.map(ui),
            computed: summary.computed.map(ui),
            completion: summary.completion.map(ui),
            figures: figures(
                summary.totals.decode(),
                summary.totals.prompt(),
                summary.first_token_median,
            ),
            wall_ms: summary.totals.wall().get(),
        },
    }
}

pub(crate) fn ledger_of(path: &[Arc<Entry>]) -> Ledger {
    let mut ledger = Ledger::new();
    let mut run: u32 = 0;
    let mut user_side = false;
    for entry in path {
        match &entry.body {
            EntryBody::User(_) => {
                if !user_side {
                    run = run.saturating_add(1);
                }
                user_side = true;
            }
            EntryBody::Assistant(answer) => {
                user_side = false;
                if let Some(speed) = answer.speed
                    && !answer.answer.held_nothing()
                {
                    ledger.push(Requested {
                        run,
                        usage: answer.usage,
                        speed,
                    });
                }
            }
            EntryBody::Header(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_)
            | EntryBody::Policy(_) => user_side = false,
        }
    }
    ledger
}
