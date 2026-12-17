use std::time::Duration;

use tongs_core::clock::SystemClock;
use tongs_core::engine::EngineId;
use tongs_core::engine::openai::OpenAi;
use tongs_core::probe::{self, AskAgain, BudgetAsked, BusyQuestion, Seats};
use tongs_core::run::{Harness, RandomJitter, SessionError, TokioTimer};
use tongs_core::units::Millis;
use tongs_core::wire::WireError;

use super::{Ask, Declaring, Learned};

const UNKNOWN_BUILD: &str = "unknown";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Learning {
    pub(crate) learned: Learned,
    pub(crate) not_kept: Option<String>,
}

pub(crate) fn handle(engine: &OpenAi) -> OpenAi {
    engine.with_first_byte(Duration::from_millis(probe::BUDGET_ASK_LIMIT.get()))
}

pub(crate) async fn learn(
    asker: &OpenAi,
    harness: &Harness,
    id: &EngineId,
    ask: &Ask,
    may_ask: bool,
) -> Result<Learning, SessionError> {
    let asking = probe::ask_budget(
        asker,
        &TokioTimer,
        ask.default_budget(),
        ask.budget_field(),
        ask.extra_body(),
    );
    learn_by(asker, harness, id, may_ask && ask.wants_a_budget(), asking).await
}

pub(crate) async fn learn_while_busy(
    asker: &OpenAi,
    harness: &Harness,
    id: &EngineId,
    ask: &Ask,
    may_ask: bool,
    limit: Millis,
    told: &mut impl FnMut(AskAgain),
) -> Result<Learning, SessionError> {
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    let question = BusyQuestion {
        budget: ask.default_budget(),
        field: ask.budget_field(),
        extra: ask.extra_body(),
        limit,
    };
    let jitter = RandomJitter::new();
    let asking = probe::ask_budget_while_busy(asker, &seats, &jitter, &question, told);
    learn_by(asker, harness, id, may_ask && ask.wants_a_budget(), asking).await
}

async fn learn_by(
    asker: &OpenAi,
    harness: &Harness,
    id: &EngineId,
    may_ask: bool,
    asking: impl Future<Output = Result<BudgetAsked, WireError>>,
) -> Result<Learning, SessionError> {
    let facts = harness.facts(id).await?;
    let learned = Learned::of(facts.budget.as_ref(), Declaring::of(asker.declared()));
    if !(may_ask && learned.may_be_asked()) {
        return Ok(Learning {
            learned,
            not_kept: None,
        });
    }
    let answer = asking.await.map_err(SessionError::Wire)?;
    let build = asker
        .declared()
        .and_then(|declared| declared.build.as_deref())
        .unwrap_or(UNKNOWN_BUILD);
    Ok(Learning {
        learned: Learned::asked(answer),
        not_kept: keep(harness, id, answer, build).await,
    })
}

async fn keep(harness: &Harness, id: &EngineId, asked: BudgetAsked, build: &str) -> Option<String> {
    let fact = asked.fact(build)?;
    harness.record_budget(id, fact).await.err().map(|error| {
        format!(
            "thinking_budget_not_kept: what the one request asked of the server settled could not be kept, so the next start asks again: {error}"
        )
    })
}
