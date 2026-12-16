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
use tongs_core::run::{SessionError, TokioTimer};
use tongs_core::store::{DirStore, FactStore, Holder};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_core::wire::{ExtraFields, ReasoningBudget, WireError};

use self::report::{EntryBudget, Kept, Seen};
use crate::app::{self, Env, Process, SESSIONS};
use crate::args::{self, DoctorArgs};
use crate::config;
use crate::effort::{Ask, Declaring, EffortField, Learned};
use crate::exit::Exit;
use crate::failure::Failure;
use crate::state_dir;

const UNKNOWN_BUILD: &str = "unknown";

const PROPS: &str = "/props";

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
        let extra = &settings.extra_body;
        let mut found = probe::run(&engine, &seats, began, settings.reasoning, extra).await;
        let build = engine
            .declared()
            .and_then(|declared| declared.build.as_deref())
            .unwrap_or(UNKNOWN_BUILD);
        let hosted_cache = if args.hosted_cache {
            hosted_probe(&engine, &seats, began, &mut found, extra).await
        } else {
            None
        };
        let mut measured = found.facts(build);
        if let Some(GranularResult::Measured(seen)) = &hosted_cache {
            measured.reuse = Some(seen.fact(build));
        }
        let (entry_budget, budget_tokens, budget_field, asked) =
            probe_budget(&engine, &settings, may_ask, build, &mut measured, extra)
                .await
                .map_err(|error| Failure::Session(SessionError::Wire(error)))?;
        let count = if matches!(found.usage, Check::Failed(probe::Failure::Request(_))) {
            None
        } else {
            Some(probe::ask_count(&engine, seats.timer, extra).await)
        };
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
            loaded_window: engine.loaded_window(),
            configured_window: settings.context.map(Tokens::new),
            count: count.as_ref(),
            count_path: engine.count_path(),
            found: &found,
            budget: asked,
            budget_field,
            budget_tokens,
            entry_budget,
            hosted_cache: hosted_cache.as_ref(),
            extra_body: Some(extra),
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

async fn probe_budget<'a>(
    engine: &OpenAi,
    settings: &'a config::Resolved,
    may_ask: bool,
    build: &str,
    measured: &mut Measured,
    extra: &ExtraFields,
) -> Result<(EntryBudget, ReasoningBudget, &'a str, Option<BudgetAsked>), WireError> {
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
                extra,
            )
            .await?,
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
    Ok((entry_budget, budget_tokens, budget_field, asked))
}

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

async fn hosted_probe(
    engine: &OpenAi,
    seats: &Seats<'_>,
    began: UnixMillis,
    found: &mut Findings,
    extra: &ExtraFields,
) -> Option<GranularResult> {
    let options = hosted_options(found)?;
    let granular = Box::pin(probe::probe_granular(engine, seats, began, options, extra)).await;
    found.requests += granular_requests(&granular);
    Some(granular)
}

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

fn bounded(config: OpenAiConfig) -> OpenAiConfig {
    config.timeouts(Timeouts::default().with_first_byte(Duration::from_millis(probe::BOUND.get())))
}

#[cfg(test)]
mod tests;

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
