//! What a start learns of how an engine takes a thinking budget when its entry declares no `effort_field`: the one place that
//! reads what the server declared and what was kept for the engine, asks the server once when neither says, and keeps what
//! the answer came to. The decision of what the facts mean is [`Learned::of`] and [`Learned::asked`]; this is the order and the
//! request.
//!
//! The order is the order of cost: a kept fact and the server's own declaration are free, so they come first, and the one
//! request is made only when a start has nothing else to go on, which is once per engine id (what it settled is kept in the
//! engine's fact file, where `tongs doctor --save` keeps its facts). A request that settles nothing keeps nothing and is asked
//! again at the next start. Nothing here fails a start: a fact that cannot be kept is a row.

use std::time::Duration;

use tongs_core::engine::EngineId;
use tongs_core::engine::openai::OpenAi;
use tongs_core::probe::{self, BudgetAsked};
use tongs_core::run::{Harness, SessionError, TokioTimer};

use super::{Ask, Declaring, Learned};

/// The build a fact kept by an ask names when the server declared none, as `tongs doctor --save` names it.
const UNKNOWN_BUILD: &str = "unknown";

/// What a start learned, and a row for what it could not keep.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Learning {
    /// What is known of how the engine takes a thinking budget.
    pub(crate) learned: Learned,
    /// Why what the ask settled is not kept, when it could not be: the next start asks again.
    pub(crate) not_kept: Option<String>,
}

/// A handle on `engine` for asking it, made before the engine is handed to a harness: the same connection pool, and what the
/// server declared when it attached.
pub(crate) fn handle(engine: &OpenAi) -> OpenAi {
    engine.with_first_byte(Duration::from_millis(probe::BUDGET_ASK_LIMIT.get()))
}

/// What a start knows of how `asker`'s engine takes a thinking budget, whose entry is `ask`: a kept fact, else what the server
/// declared, else, when `may_ask` (the person has not turned it off) and the ask is one a budget settles, one request that
/// carries the field, whose outcome is kept in `harness`'s fact store when it settles something.
///
/// # Errors
///
/// [`SessionError::Journal`] when the engine's fact file does not read: a fact file that is refused is named, never read as no
/// fact.
///
/// # Cancel safety
///
/// Cancel safe: dropped at an await, the request in flight is cancelled; a fact is kept whole or not at all.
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
    let answer =
        probe::ask_budget(asker, &TokioTimer, ask.default_budget(), ask.budget_field()).await;
    let build = asker
        .declared()
        .and_then(|declared| declared.build.as_deref())
        .unwrap_or(UNKNOWN_BUILD);
    Ok(Learning {
        learned: Learned::asked(answer),
        not_kept: keep(harness, id, answer, build).await,
    })
}

/// Keeps what `asked` settled, if it settled anything: why it could not be kept, when it could not.
async fn keep(harness: &Harness, id: &EngineId, asked: BudgetAsked, build: &str) -> Option<String> {
    let fact = asked.fact(build)?;
    harness.record_budget(id, fact).await.err().map(|error| {
        format!(
            "thinking_budget_not_kept: what the one request asked of the server settled could not be kept, so the next start asks again: {error}"
        )
    })
}
