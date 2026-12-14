//! Speed in the CLI's words: the core's figures ([`tongs_core::speed`]) as the numbers the UI says, as the JSON the headless
//! run writes, and as the `/stats` card; and the speed ledger of a journal's path, which a reopened session shows as the
//! session that ran it did.

use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::entry::{Entry, EntryBody};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::speed::{Decode, Ledger, Prefill, Requested, Source, Speed, Summary, Totals};
use tongs_core::units::{Millis, Tokens};
use tongs_tui::{
    DecodeRate, Figures, RateSource, StatsCard, StatsRequest, StatsSession, Tokens as UiTokens,
};

/// The figures the UI says, from the parts the core measured.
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

/// The figures of a run's totals: the decode and prompt totals and the first request's wait.
pub(crate) fn totals_figures(totals: &Totals) -> Figures {
    figures(totals.decode(), totals.prompt(), totals.first_token())
}

/// Whether `figures` says anything: a run no request of which was measured sends the UI nothing.
pub(crate) const fn is_measured(figures: &Figures) -> bool {
    figures.decode.is_some() || figures.prompt_milli.is_some() || figures.first_token_ms.is_some()
}

/// The `speed` object of the `result` and of each request's `turn_ended` event: the rates in tokens a second with their
/// sources, whether each is a `sample` (over fewer tokens than the floor: the value stays, marked), and the wait for the
/// first token in milliseconds. A figure that was not measured is `null`, never zero, and so is its `sample`.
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

/// The `speed` of one request, as its `turn_ended` event writes it; `null` for a turn that measured none.
pub(crate) fn request_json(speed: Option<&Speed>) -> Value {
    speed.map_or(Value::Null, |speed| {
        json(speed.decode, speed.prompt, speed.first_token)
    })
}

/// The `speed` of a run, as the `result` writes it: the totals of its requests.
pub(crate) fn totals_json(totals: &Totals) -> Value {
    json(totals.decode(), totals.prompt(), totals.first_token())
}

/// A count as the UI's.
const fn ui(tokens: Tokens) -> UiTokens {
    UiTokens(tokens.get())
}

/// What a request's counts say of the prompt it read: the tokens reused, and the ones computed (`prompt − cached`).
fn reuse(usage: &Usage) -> (Option<Tokens>, Option<Tokens>) {
    match usage.reused {
        Reused::Reported { prompt, cached } => (Some(cached), prompt.checked_sub(cached)),
        Reused::NotReported => (None, None),
    }
}

/// The `/stats` card: a row each request of the newest run, and the session's requests added up.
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

/// The requests of a path that carry a speed, in order, each with the run it belongs to: a run is the entries from one
/// typed prompt to the next, so the requests after its tool calls are its own. A request written before speed was kept
/// has none and is not in the ledger: nothing is made up for it.
pub(crate) fn ledger_of(path: &[Arc<Entry>]) -> Ledger {
    let mut ledger = Ledger::new();
    let mut run: u32 = 0;
    let mut user_side = false;
    for entry in path {
        match &entry.body {
            // A prompt of several parts is several entries, consecutive: one run.
            EntryBody::User(_) => {
                if !user_side {
                    run = run.saturating_add(1);
                }
                user_side = true;
            }
            EntryBody::Assistant(answer) => {
                user_side = false;
                if let Some(speed) = answer.speed {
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
