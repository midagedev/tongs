use crate::engine::Answer;
use crate::events::Event;
use crate::units::{Bytes, Tokens};
use crate::wire::{ReasoningBudget, RequestFields};

// PIN(2026-12-16): a sixteenth of the budget, a design value [d]. No server tongs reads says how many tokens a
// thought held, so its count is the reply's completion tokens in the share the reasoning's bytes are of the reply's
// bytes. After a thought of R tokens, a call of T tokens that takes k times the thought's bytes to a token makes that
// count R * (1 + T/R) / (1 + k * T/R). The cut thoughts of #37 were 4,093 to 4,096 tokens of a 4,096 budget, each
// followed by a call of a few hundred bytes, T/R about 2.5 % [u]: the count is all of R at k = 1, 97 % at k = 2, and a
// sixteenth under holds to k = 3.7. A thought read as cut that was not costs one request with no cap.
const MARGIN_DIVISOR: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Thought {
    Capped,
    Cut { budget: Tokens, reasoned: Tokens },
}

impl Thought {
    pub(super) fn after_calls(
        self,
        sent: Option<ReasoningBudget>,
        answer: &Answer,
        completion: Option<Tokens>,
    ) -> Self {
        match (self, sent) {
            (Self::Capped, Some(ReasoningBudget::Tokens(budget))) => {
                cut_by(budget, reasoned(answer, completion))
            }
            (Self::Capped, Some(ReasoningBudget::Unbounded) | None)
            | (Self::Cut { .. }, Some(_) | None) => Self::Capped,
        }
    }

    pub(super) fn fields(self, fields: RequestFields) -> RequestFields {
        match (self, fields.reasoning_budget) {
            (Self::Cut { .. }, Some(ReasoningBudget::Tokens(_))) => RequestFields {
                reasoning_budget: Some(ReasoningBudget::Unbounded),
                ..fields
            },
            (Self::Capped, _) | (Self::Cut { .. }, Some(ReasoningBudget::Unbounded) | None) => {
                fields
            }
        }
    }

    pub(super) fn lifted(self, turn: u32) -> Option<Event> {
        match self {
            Self::Capped => None,
            Self::Cut { budget, reasoned } => Some(Event::BudgetLifted {
                turn,
                cap: budget,
                thought: reasoned,
            }),
        }
    }
}

fn cut_by(budget: u32, reasoned: Option<Tokens>) -> Thought {
    // WHY: a server that reports no completion count gives no share to take, so the cap stays.
    let Some(reasoned) = reasoned else {
        return Thought::Capped;
    };
    let reached = u64::from(budget - budget / MARGIN_DIVISOR);
    if budget > 0 && reasoned.get() >= reached {
        Thought::Cut {
            budget: Tokens::new(u64::from(budget)),
            reasoned,
        }
    } else {
        Thought::Capped
    }
}

fn bytes_of(text: &str) -> u64 {
    Bytes::of_len(text.len()).get()
}

fn reasoned(answer: &Answer, completion: Option<Tokens>) -> Option<Tokens> {
    let thought = bytes_of(&answer.reasoning);
    let said = answer
        .calls
        .iter()
        .fold(bytes_of(&answer.text), |said, call| {
            said.saturating_add(bytes_of(call.name.as_str()))
                .saturating_add(bytes_of(&call.arguments))
        });
    let whole = thought.saturating_add(said).max(1);
    let share = u128::from(completion?.get()) * u128::from(thought) / u128::from(whole);
    u64::try_from(share).ok().map(Tokens::new)
}

#[cfg(test)]
mod tests;
