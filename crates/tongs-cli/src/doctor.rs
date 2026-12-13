//! `tongs doctor`: ask a server what it can do, in at most four small requests, and say what tongs will do about each gap.
//!
//! The order is the order of cheapness, as for every command: the arguments, the config file, the endpoint and the key, the
//! state directory (only for `--save`), and only then the network. Stage 0 asks nothing more: what the server declares at
//! `/props` was read when the adapter attached. Stage 1 is [`tongs_core::probe`]. The report ([`report`]) is printed whatever
//! it found; the exit is `0` when the engine can run a tool session and the named exit of what stopped it when it cannot.
//!
//! A server that is loading its model, is busy or refuses the key is not waited for here: the connect says which,
//! once, as a named failure.
//!
//! `--hosted-cache` asks more where the four left a hosted prompt cache's rule unread (`no_reuse` or `no_rule_fits`): pairs
//! of one longer prompt, each repeated exactly ([`probe::probe_granular`]), which measure `granular:MIN:STEP`. A rule measured
//! is the run's reuse fact, kept by `--save`; without the flag nothing more is asked.
//!
//! - [`report`]: the rows, the lines of what tongs will do, and the JSON object (pure).

pub(crate) mod report;

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use serde_json::json;
use tongs_core::clock::{Clock, SystemClock};
use tongs_core::engine::Engine;
use tongs_core::engine::openai::{OpenAi, OpenAiConfig, ServerState, Timeouts};
use tongs_core::facts::{EngineFacts, Fact, ThinkingBudget};
use tongs_core::probe::{
    self, BudgetAsked, Check, Findings, GranularOptions, GranularResult, Measured, Seats, Skipped,
};
use tongs_core::run::TokioTimer;
use tongs_core::store::{DirStore, FactStore, Holder};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_core::wire::ReasoningBudget;

use self::report::{EntryBudget, Kept, Seen};
use crate::app::{self, Env, Process, SESSIONS};
use crate::args::{self, DoctorArgs};
use crate::config;
use crate::effort::{Ask, Declaring, EffortField, Learned};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir;

/// The build `--save` records a fact against when the server declares none: a fact says which build it was measured on, and
/// "unknown" is the word the engine's id uses for what a server does not say.
const UNKNOWN_BUILD: &str = "unknown";

/// The route a server declares itself at, which a kept declaration names as its source.
const PROPS: &str = "/props";

/// Runs `tongs doctor`: the report goes to `out`.
///
/// # Errors
///
/// A [`Failure`] from the settings, the key, the endpoint or the state directory (`--save`), from the connect (a server that
/// is loading, busy, refuses the key or is not there), from writing the report, and from reading or writing the stored
/// facts.
pub(crate) fn run(
    args: &DoctorArgs,
    env: Env<'_>,
    process: &Process,
    out: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Process { os, holder, .. } = *process;
    let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    if settings.endpoint.is_none() {
        return Err(Failure::Args(args::missing_endpoint()));
    }
    let (_, config) = app::engine_config(&settings, env)?;
    let may_ask = settings.ask_budget.may_ask();
    let state = if args.save {
        Some(state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?)
    } else {
        None
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    runtime.block_on(async {
        let began = SystemClock.now();
        let engine = match OpenAi::connect(bounded(config)).await {
            Ok(engine) => engine,
            Err(error) => {
                if args.json {
                    let named = error.state().map(ServerState::name);
                    let refused = json!({
                        "connected": false,
                        "state": named,
                        "detail": error.to_string(),
                    });
                    writeln!(out, "{refused}").map_err(Failure::Output)?;
                }
                return Err(Failure::connect(error, &settings));
            }
        };
        let seats = Seats {
            clock: &SystemClock,
            timer: &TokioTimer,
        };
        let mut found = probe::run(&engine, &seats, began, settings.reasoning).await;
        let build = engine
            .declared()
            .and_then(|declared| declared.build.as_deref())
            .unwrap_or(UNKNOWN_BUILD);
        let hosted_cache = if args.hosted_cache {
            hosted_probe(&engine, &seats, began, &mut found).await
        } else {
            None
        };
        let mut measured = found.facts(build);
        if let Some(GranularResult::Measured(seen)) = &hosted_cache {
            measured.reuse = Some(seen.fact(build));
        }
        let (entry_budget, budget_tokens, budget_field, asked) =
            probe_budget(&engine, &settings, may_ask, build, &mut measured).await;
        let (reuse, rate, budget) = (
            measured.reuse.as_ref().map(|fact| fact.value),
            measured.prefill.as_ref().map(|fact| fact.value.get()),
            measured.budget.as_ref().map(|fact| fact.value),
        );
        let kept = match (&state, measured.is_empty()) {
            (_, true) => Kept::Nothing,
            (None, false) => Kept::NotAsked {
                reuse,
                rate,
                budget,
            },
            (Some(state), false) => {
                keep(&engine, measured, state, holder).await?;
                Kept::Written {
                    reuse,
                    rate,
                    budget,
                    state,
                }
            }
        };
        let seen = Seen {
            id: engine.id(),
            declared: engine.declared(),
            configured_window: settings.context.map(Tokens::new),
            found: &found,
            budget: asked,
            budget_field,
            budget_tokens,
            entry_budget,
            hosted_cache: hosted_cache.as_ref(),
        };
        let text = if args.json {
            format!("{}\n", report::json(&seen, &kept))
        } else {
            report::text(&seen, &kept)
        };
        out.write_all(text.as_bytes()).map_err(Failure::Output)?;
        Ok(report::exit(&found))
    })
}

/// Resolves the engine's thinking-budget capability by declaration or one bounded probe request, updating
/// `measured.budget` in place.
///
/// # Cancel safety
///
/// Cancel safe: [`probe::ask_budget`] is, and `measured.budget` is only updated after it returns.
async fn probe_budget<'a>(
    engine: &OpenAi,
    settings: &'a config::Resolved,
    may_ask: bool,
    build: &str,
    measured: &mut Measured,
) -> (EntryBudget, ReasoningBudget, &'a str, Option<BudgetAsked>) {
    // How a server takes a thinking budget is declared when it says so in the one word read, and else shown by one request
    // that carries the field, which a start makes too and asks only what it has no other answer to. The doctor asks again
    // whatever is kept: it is how a refusal that was kept is undone. An entry whose `effort_field` says the engine
    // takes its effort another way is not asked: tongs sends it no `reasoning_budget`, whatever the answer would be, and
    // the report says the budget is not used, whatever the server declares.
    let budget_ask = Ask::of(settings);
    let budget_tokens = budget_ask.default_budget();
    let budget_field = settings.budget_field_name();
    let entry_takes_budget = settings
        .effort_field
        .is_none_or(|field| field == EffortField::ReasoningBudget);
    let entry_budget = if entry_takes_budget {
        EntryBudget::Allowed
    } else {
        EntryBudget::OtherEffortField
    };
    let asked = if may_ask
        && entry_budget == EntryBudget::Allowed
        && Learned::of(None, Declaring::of(engine.declared())).may_be_asked()
    {
        Some(
            probe::ask_budget(
                engine,
                &TokioTimer,
                budget_tokens,
                budget_ask.budget_field(),
            )
            .await,
        )
    } else {
        None
    };
    measured.budget = match asked {
        Some(asked) => asked.fact(build),
        None => engine
            .declared()
            .filter(|declared| declared.budget_per_request())
            .map(|_| Fact::declared(ThinkingBudget::PerRequest, PROPS)),
    };
    (entry_budget, budget_tokens, budget_field, asked)
}

/// `--hosted-cache`: where the plain questions left a hosted prompt cache's rule unread, the options of the granular probe
/// that measures it, else `None`. A repeat that reused nothing of its short prompt is a lower bound on the rule's minimum,
/// so it seeds the probe ([`GranularOptions::known_zero_at`]); counts that fit no rule give it nothing to seed. A rule the
/// questions read, a check they could not make, and a failure that is not the cache's (the request itself failed) ask
/// nothing more.
fn hosted_options(found: &Findings) -> Option<GranularOptions> {
    match &found.reuse {
        Check::Failed(probe::Failure::NoReuse { prompt }) => Some(GranularOptions {
            known_zero_at: Some(*prompt),
            ..GranularOptions::default()
        }),
        Check::Failed(probe::Failure::NoRule { .. }) => Some(GranularOptions::default()),
        Check::Passed(_)
        | Check::NotDeclared
        | Check::NotChecked(
            Skipped::PlainRequestFailed
            | Skipped::CountsNotReported
            | Skipped::Bound
            | Skipped::CutByLimit { .. }
            | Skipped::HeldNothing
            | Skipped::CutNoRule { .. },
        )
        | Check::Failed(
            probe::Failure::Request(_)
            | probe::Failure::NotBuilt(_)
            | probe::Failure::NoUsage
            | probe::Failure::UsageIncomplete
            | probe::Failure::NoRate
            | probe::Failure::TooFewTokens { .. }
            | probe::Failure::NoCall
            | probe::Failure::CallAsText
            | probe::Failure::BadCall { .. }
            | probe::Failure::CachedAbovePrompt,
        ) => None,
    }
}

/// `--hosted-cache`: measures a hosted prompt cache's `granular:MIN:STEP` rule where the plain questions left one unread
/// ([`hosted_options`]), counts the probe's requests in `found`, and returns what it came to; `None` where nothing was
/// asked, so the rows say what the questions showed.
///
/// # Cancel safety
///
/// Cancel safe: [`probe::probe_granular`] is, and nothing is kept here before it returns.
async fn hosted_probe(
    engine: &OpenAi,
    seats: &Seats<'_>,
    began: UnixMillis,
    found: &mut Findings,
) -> Option<GranularResult> {
    let options = hosted_options(found)?;
    // Boxed: the probe's future carries a request, its calibrator and its samples, and the run's one future already
    // carries the plain questions'; `chat::runtime` boxes a large future the same way under `clippy::large_futures`.
    let granular = Box::pin(probe::probe_granular(engine, seats, began, options)).await;
    found.requests += granular_requests(&granular);
    Some(granular)
}

/// The chat requests the granular probe sent, whichever way it came out: they are the run's too.
fn granular_requests(granular: &GranularResult) -> u32 {
    match granular {
        GranularResult::Measured(seen) => seen.requests,
        GranularResult::NoReuse { requests, .. }
        | GranularResult::NoRule { requests, .. }
        | GranularResult::CountsNotReported { requests }
        | GranularResult::RequestFailed { requests, .. }
        | GranularResult::Bound { requests, .. } => *requests,
    }
}

/// `config` with the connect's wait for a first byte cut to the run's bound: a server that takes the connection and holds
/// `/props` is waited for one minute, as every other question, not for the transport's ceiling for a server that is loading
/// (the chat and `tongs run` wait that long; a check of what a server can do names it and goes on).
fn bounded(config: OpenAiConfig) -> OpenAiConfig {
    config.timeouts(Timeouts::default().with_first_byte(Duration::from_millis(probe::BOUND.get())))
}

#[cfg(test)]
mod tests;

/// Writes what the run measured into the engine's facts under `state`, over what is stored there: a fact it did not measure
/// stays as it was, and a fact it did is the probed one.
///
/// # Errors
///
/// [`Failure::Facts`] when the stored file does not read or the new one cannot be written.
async fn keep(
    engine: &OpenAi,
    measured: probe::Measured,
    state: &Path,
    holder: Holder,
) -> Result<(), Failure> {
    let store = DirStore::new(state.join(SESSIONS), holder);
    let id = engine.id();
    let stored = store.read_facts(id).await.map_err(Failure::Facts)?;
    let facts = measured.over(stored.unwrap_or_else(EngineFacts::default));
    store.write_facts(id, &facts).await.map_err(Failure::Facts)
}
