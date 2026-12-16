use std::time::Duration;

use tongs_core::engine::EngineId;
use tongs_core::engine::openai::OpenAi;
use tongs_core::probe::{self, BudgetAsked};
use tongs_core::run::{Harness, SessionError, TokioTimer};
use tongs_core::wire::ExtraFields;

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
    let facts = harness.facts(id).await?;
    let learned = Learned::of(facts.budget.as_ref(), Declaring::of(asker.declared()));
    if !(may_ask && ask.wants_a_budget() && learned.may_be_asked()) {
        return Ok(Learning {
            learned,
            not_kept: None,
        });
    }
    let answer = probe::ask_budget(
        asker,
        &TokioTimer,
        ask.default_budget(),
        ask.budget_field(),
        &ExtraFields::new(),
    )
    .await;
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
